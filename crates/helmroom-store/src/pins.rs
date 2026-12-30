use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::pins::{
    CreatePinRequest, PIN_BODY_MAX_BYTES, PinFilter, PinId, PinItem, PinScope, UpdatePinRequest,
    normalize_pin_tag, normalize_pin_tags, truncate_utf8_bytes, validate_pin_body,
    validate_pin_scope_targets, validate_pin_title, validate_source_message_id,
};
use helmroom_core::types::{ChatMessage, MissionId, ProjectId, WorkerId, WorkspaceId};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::db::{
    CHAT_SELECT_COLS, CaptainStore, map_chat_row, map_sql_err, verify_principal_alive_tx,
};

const PIN_SELECT_COLS: &str = "id, workspace_id, scope, project_id, mission_id, worker_id, source_message_id, title, body, tags_json, include_in_agent_context, visible_to_crewmates, pinned_by, created_at, updated_at";

fn require_pin_read_scope(principal: &Principal) -> Result<(), CaptainError> {
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(());
    }
    if principal.require_scope(Scope::MissionRead).is_err() {
        principal.require_scope(Scope::WorkerRead)?;
    }
    Ok(())
}

fn require_pin_write_scope(principal: &Principal) -> Result<(), CaptainError> {
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(());
    }
    if principal.require_scope(Scope::WorkspaceWrite).is_err() {
        principal.require_scope(Scope::ChatSend)?;
    }
    Ok(())
}

fn authorize_pin_write_target(
    principal: &Principal,
    scope: PinScope,
    mission_id: Option<&MissionId>,
    worker_id: Option<&WorkerId>,
) -> Result<(), CaptainError> {
    require_pin_write_scope(principal)?;
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(());
    }
    match scope {
        PinScope::Global | PinScope::Project => Err(CaptainError::new(
            ErrorCode::Forbidden,
            format!(
                "{} '{}' cannot create, edit, or delete {}-scoped pins.",
                principal.actor_type.as_str(),
                principal.actor_id,
                scope.as_str()
            ),
            "Agent tokens may only write pins scoped to their own mission or crewmate room. Ask a human operator for global or project pins.",
        )),
        PinScope::Mission => {
            if let Some(scoped_mid) = &principal.mission_scope
                && mission_id != Some(scoped_mid)
            {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Token is scoped to mission '{}' and cannot write pins for another mission.",
                        scoped_mid.as_str()
                    ),
                    "Scope the pin to your own mission_id.",
                ));
            }
            Ok(())
        }
        PinScope::Worker => {
            if let Some(scoped_mid) = &principal.mission_scope
                && let Some(mid) = mission_id
                && mid != scoped_mid
            {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Token is scoped to mission '{}' and cannot write pins for another mission.",
                        scoped_mid.as_str()
                    ),
                    "Scope the pin to your own mission and crewmate ID.",
                ));
            }
            if let Some(scoped_wid) = &principal.worker_scope
                && worker_id != Some(scoped_wid)
            {
                return Err(CaptainError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Crewmate '{}' may only write worker-scoped pins for itself.",
                        scoped_wid.as_str()
                    ),
                    format!(
                        "Pass worker_id='{}' or scope='mission'.",
                        scoped_wid.as_str()
                    ),
                ));
            }
            Ok(())
        }
    }
}

#[derive(Debug, Clone)]
enum PinReadVisibility {
    AllWorkspace {
        is_crewmate: bool,
    },
    ScopedMission {
        is_crewmate: bool,
        mission_id: MissionId,
        project_id: Option<ProjectId>,
        worker_id: Option<WorkerId>,
    },
}

impl PinReadVisibility {
    const fn is_crewmate(&self) -> bool {
        match self {
            Self::AllWorkspace { is_crewmate } | Self::ScopedMission { is_crewmate, .. } => {
                *is_crewmate
            }
        }
    }

    fn can_see(&self, pin: &PinItem) -> bool {
        if self.is_crewmate() && pin.is_captain_only() {
            return false;
        }
        match self {
            Self::AllWorkspace { .. } => true,
            Self::ScopedMission {
                mission_id,
                project_id,
                worker_id,
                ..
            } => match pin.scope {
                PinScope::Global => true,
                PinScope::Project => {
                    project_id.is_some() && pin.project_id.as_ref() == project_id.as_ref()
                }
                PinScope::Mission => pin.mission_id.as_ref() == Some(mission_id),
                PinScope::Worker => {
                    if pin.mission_id.as_ref() != Some(mission_id) {
                        return false;
                    }
                    match worker_id {
                        Some(own_wid) => pin.worker_id.as_ref() == Some(own_wid),
                        None => true,
                    }
                }
            },
        }
    }
}

fn resolve_pin_read_visibility(
    conn: &rusqlite::Connection,
    principal: &Principal,
) -> Result<PinReadVisibility, CaptainError> {
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(PinReadVisibility::AllWorkspace { is_crewmate: false });
    }
    let is_crewmate = principal.worker_scope.is_some() || principal.actor_type == ActorType::Worker;
    let Some(scoped_mid) = &principal.mission_scope else {
        return Ok(PinReadVisibility::AllWorkspace { is_crewmate });
    };
    let proj_raw: Option<String> = conn
        .query_row(
            "SELECT project_id FROM missions WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), scoped_mid.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?
        .flatten();
    let project_id = proj_raw.as_deref().map(ProjectId::parse).transpose()?;
    Ok(PinReadVisibility::ScopedMission {
        is_crewmate,
        mission_id: scoped_mid.clone(),
        project_id,
        worker_id: principal.worker_scope.clone(),
    })
}

fn require_pin_visible(
    conn: &rusqlite::Connection,
    principal: &Principal,
    pin: &PinItem,
) -> Result<(), CaptainError> {
    if resolve_pin_read_visibility(conn, principal)?.can_see(pin) {
        return Ok(());
    }
    Err(CaptainError::new(
        ErrorCode::Forbidden,
        format!(
            "Pin '{}' is outside your token's visible scope.",
            pin.id.as_str()
        ),
        "Use only pins visible to your token: global, your project, or your own mission/room, excluding Captain-only pins for crewmates.",
    ))
}

// Supervisor tokens already use these IDs. Manually minted tokens can use a
// display label as actor_id, so bind ownership to the authenticated scopes.
fn pin_creator_id(principal: &Principal) -> Result<String, CaptainError> {
    let id = principal.actor_id.as_str();
    let scoped_id = match principal.actor_type {
        ActorType::Captain => principal
            .mission_scope
            .as_ref()
            .map(|mid| format!("captain:{}", mid.as_str())),
        ActorType::Worker => principal
            .worker_scope
            .as_ref()
            .map(|wid| format!("worker:{}", wid.as_str())),
        ActorType::Operator | ActorType::System | ActorType::ExternalAgent => {
            // Do not let a handle in a reserved namespace confer agent ownership.
            if id.starts_with("captain:") || id.starts_with("worker:") {
                return Ok(format!("{}:{id}", principal.actor_type.as_str()));
            }
            return Ok(id.to_owned());
        }
    };
    // Never reinterpret a conflicting canonical ID as a display label.
    scoped_id
        .filter(|scoped| !is_agent_pin_id(id) || scoped == id)
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::Forbidden,
                "Pin ownership requires a scoped Captain or crewmate token.",
                "Use your own mission or crewmate token.",
            )
        })
}

fn is_agent_pin_id(id: &str) -> bool {
    id.starts_with("captain:m-") || id.starts_with("worker:w-")
}

fn authorize_pin_mutation_owner(
    tx: &Transaction<'_>,
    principal: &Principal,
    existing: &PinItem,
) -> Result<(), CaptainError> {
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(());
    }
    let creator = existing.pinned_by.as_str();
    if matches!(principal.actor_type, ActorType::Captain | ActorType::Worker)
        && creator == pin_creator_id(principal)?
    {
        return Ok(());
    }

    // Operators may move pins between missions. Check the creator's actual
    // membership, not just the pin's current target or its worker: prefix.
    if principal.actor_type == ActorType::Captain
        && let Some(mid) = &principal.mission_scope
        && let Some(wid) = creator.strip_prefix("worker:")
    {
        let in_crew: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM workers
                 WHERE workspace_id = ?1 AND mission_id = ?2 AND id = ?3)",
                params![principal.workspace_id.as_str(), mid.as_str(), wid],
                |row| row.get(0),
            )
            .map_err(map_sql_err)?;
        if in_crew {
            return Ok(());
        }
    }

    if is_agent_pin_id(creator) {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "This pin belongs to another agent.",
            "Crewmates can only modify their own pins. Captains can also manage pins created by their own crew.",
        ));
    }
    Err(CaptainError::new(
        ErrorCode::Forbidden,
        "Agents cannot edit or delete pins created by a human operator.",
        "Only a human operator may modify or remove human-created pins. Agents may only edit or delete pins they created.",
    ))
}

fn authorize_source_message_visibility(
    principal: &Principal,
    msg: &ChatMessage,
) -> Result<(), CaptainError> {
    if matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    ) {
        return Ok(());
    }
    if let Some(scoped_mid) = &principal.mission_scope
        && &msg.mission_id != scoped_mid
    {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Cannot pin a chat message from another mission.",
            "Pin messages only from chatrooms visible to your token.",
        ));
    }
    if let Some(scoped_wid) = &principal.worker_scope
        && msg.room_worker_id.as_ref() != Some(scoped_wid)
    {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Crewmates may only pin chat messages from their own chatroom.",
            "Select a message from your own room or provide an explicit pin body.",
        ));
    }
    Ok(())
}

fn map_pin_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<PinItem, CaptainError>> {
    let id_raw: String = r.get(0)?;
    let ws_raw: String = r.get(1)?;
    let scope_raw: String = r.get(2)?;
    let project_raw: Option<String> = r.get(3)?;
    let mission_raw: Option<String> = r.get(4)?;
    let worker_raw: Option<String> = r.get(5)?;
    let source_msg: Option<String> = r.get(6)?;
    let title: String = r.get(7)?;
    let body: String = r.get(8)?;
    let tags_json: String = r.get(9)?;
    let include_ctx: i64 = r.get(10)?;
    let visible_to_crewmates: i64 = r.get(11)?;
    let pinned_by: String = r.get(12)?;
    let created_at: i64 = r.get(13)?;
    let updated_at: i64 = r.get(14)?;

    Ok((|| {
        let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
        Ok(PinItem {
            id: PinId::parse(&id_raw)?,
            workspace_id: WorkspaceId::parse(&ws_raw)?,
            scope: PinScope::parse(&scope_raw)?,
            project_id: project_raw.as_deref().map(ProjectId::parse).transpose()?,
            mission_id: mission_raw.as_deref().map(MissionId::parse).transpose()?,
            worker_id: worker_raw.as_deref().map(WorkerId::parse).transpose()?,
            source_message_id: source_msg,
            title,
            body,
            tags,
            include_in_agent_context: include_ctx != 0,
            visible_to_crewmates: visible_to_crewmates != 0,
            pinned_by,
            created_at,
            updated_at,
        })
    })())
}

fn verify_scope_targets_exist_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    scope: PinScope,
    project_id: Option<&ProjectId>,
    mission_id: Option<&MissionId>,
    worker_id: Option<&WorkerId>,
) -> Result<(), CaptainError> {
    match scope {
        PinScope::Global => Ok(()),
        PinScope::Project => {
            let Some(pid) = project_id else {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Project pins require project_id.",
                    "Pass a valid project_id.",
                ));
            };
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM projects WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), pid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Project '{}' not found.", pid.as_str()),
                    "Verify the project_id exists in this workspace.",
                ));
            }
            Ok(())
        }
        PinScope::Mission => {
            let Some(mid) = mission_id else {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Mission pins require mission_id.",
                    "Pass a valid mission_id.",
                ));
            };
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM missions WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), mid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            if exists.is_none() {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Mission '{}' not found.", mid.as_str()),
                    "Verify the mission_id exists in this workspace.",
                ));
            }
            Ok(())
        }
        PinScope::Worker => {
            let (Some(mid), Some(wid)) = (mission_id, worker_id) else {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "Worker pins require mission_id and worker_id.",
                    "Pass a valid worker_id and mission_id.",
                ));
            };
            let worker_mid: Option<String> = tx
                .query_row(
                    "SELECT mission_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                    params![workspace_id.as_str(), wid.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            let Some(actual_mid) = worker_mid else {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Crewmate '{}' not found.", wid.as_str()),
                    "Verify the worker_id exists in this workspace.",
                ));
            };
            if actual_mid != mid.as_str() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!(
                        "Crewmate '{}' belongs to mission '{}', not '{}'.",
                        wid.as_str(),
                        actual_mid,
                        mid.as_str()
                    ),
                    "Match mission_id to the crewmate's owning mission or omit mission_id.",
                ));
            }
            Ok(())
        }
    }
}

fn load_pin_by_id_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    pin_id: &PinId,
) -> Result<PinItem, CaptainError> {
    let sql = format!("SELECT {PIN_SELECT_COLS} FROM pins WHERE workspace_id = ?1 AND id = ?2");
    let found = tx
        .query_row(
            &sql,
            params![workspace_id.as_str(), pin_id.as_str()],
            map_pin_row,
        )
        .optional()
        .map_err(map_sql_err)?;
    match found {
        Some(res) => res,
        None => Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Pin '{}' not found.", pin_id.as_str()),
            "Run `helmroom pin list` to see available pins.",
        )),
    }
}

fn lookup_worker_mission_tx(
    tx: &Transaction<'_>,
    workspace_id: &WorkspaceId,
    worker_id: &WorkerId,
) -> Result<MissionId, CaptainError> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT mission_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), worker_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    let Some(mid_str) = raw else {
        return Err(CaptainError::new(
            ErrorCode::NotFound,
            format!("Crewmate '{}' not found.", worker_id.as_str()),
            "Verify the worker_id exists in this workspace.",
        ));
    };
    MissionId::parse(&mid_str)
}

fn generate_unique_pin_id_tx(tx: &Transaction<'_>) -> Result<PinId, CaptainError> {
    for _ in 0..8 {
        let candidate = format!("pin-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM pins WHERE id = ?1",
                params![candidate],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        if exists.is_none() {
            return PinId::parse(&candidate);
        }
    }
    PinId::parse(&format!(
        "pin-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    ))
}

fn matches_query(pin: &PinItem, needle_lower: &str) -> bool {
    pin.title.to_ascii_lowercase().contains(needle_lower)
        || pin.body.to_ascii_lowercase().contains(needle_lower)
        || pin
            .tags
            .iter()
            .any(|t| t.to_ascii_lowercase().contains(needle_lower))
}

impl CaptainStore {
    pub fn create_pin(
        &self,
        principal: &Principal,
        req: &CreatePinRequest,
    ) -> Result<PinItem, CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        // why: authorize before target lookups so scoped tokens cannot probe foreign IDs
        authorize_pin_write_target(
            principal,
            req.scope,
            req.mission_id.as_ref(),
            req.worker_id.as_ref(),
        )?;

        let resolved_mission_id = if req.scope == PinScope::Worker && req.mission_id.is_none() {
            if let Some(wid) = &req.worker_id {
                let mid = lookup_worker_mission_tx(&tx, &principal.workspace_id, wid)?;
                authorize_pin_write_target(principal, req.scope, Some(&mid), Some(wid))?;
                Some(mid)
            } else {
                None
            }
        } else {
            req.mission_id.clone()
        };

        validate_pin_scope_targets(
            req.scope,
            req.project_id.as_ref(),
            resolved_mission_id.as_ref(),
            req.worker_id.as_ref(),
        )?;

        verify_scope_targets_exist_tx(
            &tx,
            &principal.workspace_id,
            req.scope,
            req.project_id.as_ref(),
            resolved_mission_id.as_ref(),
            req.worker_id.as_ref(),
        )?;

        let clean_title = validate_pin_title(&req.title)?;
        let clean_tags = normalize_pin_tags(&req.tags)?;
        let source_message_id = validate_source_message_id(req.source_message_id.as_deref())?;

        let clean_body = if let Some(ref msg_id) = source_message_id {
            let msg_sql = format!(
                "SELECT {CHAT_SELECT_COLS} FROM chat_messages WHERE workspace_id = ?1 AND id = ?2"
            );
            let found = tx
                .query_row(
                    &msg_sql,
                    params![principal.workspace_id.as_str(), msg_id],
                    map_chat_row,
                )
                .optional()
                .map_err(map_sql_err)?;
            let Some(msg_res) = found else {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Source chat message '{msg_id}' not found."),
                    "Verify the message ID exists in this workspace.",
                ));
            };
            let msg = msg_res?;
            authorize_source_message_visibility(principal, &msg)?;
            match req.body.as_deref() {
                Some(raw) if !raw.trim().is_empty() => validate_pin_body(raw)?,
                _ => {
                    let fallback_text = if msg.body.trim().is_empty() && !msg.attachments.is_empty()
                    {
                        let names: Vec<&str> =
                            msg.attachments.iter().map(|a| a.name.as_str()).collect();
                        format!("Attached files: {}", names.join(", "))
                    } else {
                        msg.body
                    };
                    let bounded = truncate_utf8_bytes(&fallback_text, PIN_BODY_MAX_BYTES);
                    validate_pin_body(&bounded)?
                }
            }
        } else {
            let raw_body = req.body.as_deref().unwrap_or("");
            validate_pin_body(raw_body)?
        };

        let pin_id = generate_unique_pin_id_tx(&tx)?;
        let tags_json = serde_json::to_string(&clean_tags).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing pin tags: {err}"),
                "Retry the request.",
            )
        })?;
        let ts = now.unix_secs();
        let pinned_by = pin_creator_id(principal)?;

        tx.execute(
            "INSERT INTO pins (id, workspace_id, scope, project_id, mission_id, worker_id, source_message_id, title, body, tags_json, include_in_agent_context, visible_to_crewmates, pinned_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                pin_id.as_str(),
                principal.workspace_id.as_str(),
                req.scope.as_str(),
                req.project_id.as_ref().map(ProjectId::as_str),
                resolved_mission_id.as_ref().map(MissionId::as_str),
                req.worker_id.as_ref().map(WorkerId::as_str),
                source_message_id.as_deref(),
                &clean_title,
                &clean_body,
                &tags_json,
                i64::from(req.include_in_agent_context),
                i64::from(req.visible_to_crewmates),
                &pinned_by,
                ts,
                ts,
            ],
        )
        .map_err(map_sql_err)?;

        tx.commit().map_err(map_sql_err)?;

        Ok(PinItem {
            id: pin_id,
            workspace_id: principal.workspace_id.clone(),
            scope: req.scope,
            project_id: req.project_id.clone(),
            mission_id: resolved_mission_id,
            worker_id: req.worker_id.clone(),
            source_message_id,
            title: clean_title,
            body: clean_body,
            tags: clean_tags,
            include_in_agent_context: req.include_in_agent_context,
            visible_to_crewmates: req.visible_to_crewmates,
            pinned_by,
            created_at: ts,
            updated_at: ts,
        })
    }

    pub fn get_pin(&self, principal: &Principal, pin_id: &PinId) -> Result<PinItem, CaptainError> {
        require_pin_read_scope(principal)?;
        let now = self.clock.now();
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let pin = load_pin_by_id_tx(&tx, &principal.workspace_id, pin_id)?;
        require_pin_visible(&tx, principal, &pin)?;
        Ok(pin)
    }

    pub fn list_pins(
        &self,
        principal: &Principal,
        filter: &PinFilter,
    ) -> Result<Vec<PinItem>, CaptainError> {
        require_pin_read_scope(principal)?;
        let tag_filter = match filter.tag.as_deref() {
            Some(raw) => normalize_pin_tag(raw)?,
            None => None,
        };
        let query_lower = filter
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let now = self.clock.now();
        let mut conn = self.read_conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;
        let visibility = resolve_pin_read_visibility(&tx, principal)?;

        let sql = format!(
            "SELECT {PIN_SELECT_COLS} FROM pins
             WHERE workspace_id = ?1
               AND (?2 IS NULL OR scope = ?2)
               AND (?3 IS NULL OR project_id = ?3)
               AND (?4 IS NULL OR mission_id = ?4)
               AND (?5 IS NULL OR worker_id = ?5)
               AND (?6 IS NULL OR visible_to_crewmates = ?6)
             ORDER BY updated_at DESC, created_at DESC, id ASC"
        );
        let mut stmt = tx.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    principal.workspace_id.as_str(),
                    filter.scope.map(PinScope::as_str),
                    filter.project_id.as_ref().map(ProjectId::as_str),
                    filter.mission_id.as_ref().map(MissionId::as_str),
                    filter.worker_id.as_ref().map(WorkerId::as_str),
                    filter.visible_to_crewmates.map(i64::from),
                ],
                map_pin_row,
            )
            .map_err(map_sql_err)?;

        let mut out = Vec::new();
        for row in rows {
            let pin = row.map_err(map_sql_err)??;
            if !visibility.can_see(&pin) {
                continue;
            }
            if let Some(ref tag) = tag_filter
                && !pin.tags.iter().any(|t| t == tag)
            {
                continue;
            }
            if let Some(ref needle) = query_lower
                && !matches_query(&pin, needle)
            {
                continue;
            }
            out.push(pin);
        }
        Ok(out)
    }

    pub fn update_pin(
        &self,
        principal: &Principal,
        pin_id: &PinId,
        req: &UpdatePinRequest,
    ) -> Result<PinItem, CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let existing = load_pin_by_id_tx(&tx, &principal.workspace_id, pin_id)?;
        authorize_pin_write_target(
            principal,
            existing.scope,
            existing.mission_id.as_ref(),
            existing.worker_id.as_ref(),
        )?;
        // why: crewmates may write mission pins, so a blind write must not reveal or unhide a Captain-only pin
        require_pin_visible(&tx, principal, &existing)?;
        authorize_pin_mutation_owner(&tx, principal, &existing)?;

        let next_scope = req.scope.unwrap_or(existing.scope);
        let scope_changed = next_scope != existing.scope;
        let (next_project_id, next_mission_id, next_worker_id) = if scope_changed {
            match next_scope {
                PinScope::Global => {
                    if req.project_id.is_some()
                        || req.mission_id.is_some()
                        || req.worker_id.is_some()
                    {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Global pins cannot specify project_id, mission_id, or worker_id.",
                            "Omit target IDs when moving a pin to global scope.",
                        ));
                    }
                    (None, None, None)
                }
                PinScope::Project => {
                    if req.mission_id.is_some() || req.worker_id.is_some() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Project pins cannot specify mission_id or worker_id.",
                            "Pass project_id only when moving a pin to project scope.",
                        ));
                    }
                    (req.project_id.clone(), None, None)
                }
                PinScope::Mission => {
                    if req.project_id.is_some() || req.worker_id.is_some() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Mission pins cannot specify project_id or worker_id.",
                            "Pass mission_id only when moving a pin to mission scope.",
                        ));
                    }
                    let mid = req
                        .mission_id
                        .clone()
                        .or_else(|| existing.mission_id.clone());
                    (None, mid, None)
                }
                PinScope::Worker => {
                    if req.project_id.is_some() {
                        return Err(CaptainError::new(
                            ErrorCode::InvalidInput,
                            "Worker pins cannot specify project_id.",
                            "Pass worker_id (and optional mission_id) for worker scope.",
                        ));
                    }
                    let wid = req.worker_id.clone();
                    let mid = if let Some(m) = req.mission_id.clone() {
                        Some(m)
                    } else if let Some(ref w) = wid {
                        authorize_pin_write_target(principal, PinScope::Worker, None, Some(w))?;
                        Some(lookup_worker_mission_tx(&tx, &principal.workspace_id, w)?)
                    } else {
                        existing.mission_id.clone()
                    };
                    (None, mid, wid)
                }
            }
        } else {
            let pid = req
                .project_id
                .clone()
                .or_else(|| existing.project_id.clone());
            let wid = req.worker_id.clone().or_else(|| existing.worker_id.clone());
            let mid = if let Some(m) = req.mission_id.clone() {
                Some(m)
            } else if next_scope == PinScope::Worker && req.worker_id.is_some() {
                if let Some(ref w) = wid {
                    authorize_pin_write_target(principal, PinScope::Worker, None, Some(w))?;
                    Some(lookup_worker_mission_tx(&tx, &principal.workspace_id, w)?)
                } else {
                    existing.mission_id.clone()
                }
            } else {
                existing.mission_id.clone()
            };
            (pid, mid, wid)
        };

        authorize_pin_write_target(
            principal,
            next_scope,
            next_mission_id.as_ref(),
            next_worker_id.as_ref(),
        )?;

        validate_pin_scope_targets(
            next_scope,
            next_project_id.as_ref(),
            next_mission_id.as_ref(),
            next_worker_id.as_ref(),
        )?;

        let target_changed = scope_changed
            || next_project_id != existing.project_id
            || next_mission_id != existing.mission_id
            || next_worker_id != existing.worker_id;
        if target_changed {
            verify_scope_targets_exist_tx(
                &tx,
                &principal.workspace_id,
                next_scope,
                next_project_id.as_ref(),
                next_mission_id.as_ref(),
                next_worker_id.as_ref(),
            )?;
        }

        let next_title = match req.title.as_deref() {
            Some(t) => validate_pin_title(t)?,
            None => existing.title,
        };
        let next_body = match req.body.as_deref() {
            Some(b) => validate_pin_body(b)?,
            None => existing.body,
        };
        let next_tags = match req.tags.as_deref() {
            Some(t) => normalize_pin_tags(t)?,
            None => existing.tags,
        };
        let next_include_ctx = req
            .include_in_agent_context
            .unwrap_or(existing.include_in_agent_context);
        let next_visible_to_crewmates = req
            .visible_to_crewmates
            .unwrap_or(existing.visible_to_crewmates);
        let tags_json = serde_json::to_string(&next_tags).map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("Failed serializing pin tags: {err}"),
                "Retry the request.",
            )
        })?;
        let ts = now.unix_secs();

        tx.execute(
            "UPDATE pins SET scope = ?1, project_id = ?2, mission_id = ?3, worker_id = ?4, title = ?5, body = ?6, tags_json = ?7, include_in_agent_context = ?8, visible_to_crewmates = ?9, updated_at = ?10 WHERE workspace_id = ?11 AND id = ?12",
            params![
                next_scope.as_str(),
                next_project_id.as_ref().map(ProjectId::as_str),
                next_mission_id.as_ref().map(MissionId::as_str),
                next_worker_id.as_ref().map(WorkerId::as_str),
                &next_title,
                &next_body,
                &tags_json,
                i64::from(next_include_ctx),
                i64::from(next_visible_to_crewmates),
                ts,
                principal.workspace_id.as_str(),
                pin_id.as_str(),
            ],
        )
        .map_err(map_sql_err)?;

        tx.commit().map_err(map_sql_err)?;

        Ok(PinItem {
            id: existing.id,
            workspace_id: existing.workspace_id,
            scope: next_scope,
            project_id: next_project_id,
            mission_id: next_mission_id,
            worker_id: next_worker_id,
            source_message_id: existing.source_message_id,
            title: next_title,
            body: next_body,
            tags: next_tags,
            include_in_agent_context: next_include_ctx,
            visible_to_crewmates: next_visible_to_crewmates,
            pinned_by: existing.pinned_by,
            created_at: existing.created_at,
            updated_at: ts,
        })
    }

    pub fn delete_pin(
        &self,
        principal: &Principal,
        pin_id: &PinId,
    ) -> Result<PinItem, CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        verify_principal_alive_tx(&tx, principal, now.unix_secs())?;

        let existing = load_pin_by_id_tx(&tx, &principal.workspace_id, pin_id)?;
        authorize_pin_write_target(
            principal,
            existing.scope,
            existing.mission_id.as_ref(),
            existing.worker_id.as_ref(),
        )?;
        // why: crewmates may write mission pins, so a blind write must not reveal or unhide a Captain-only pin
        require_pin_visible(&tx, principal, &existing)?;
        authorize_pin_mutation_owner(&tx, principal, &existing)?;

        tx.execute(
            "DELETE FROM pins WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), pin_id.as_str()],
        )
        .map_err(map_sql_err)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(existing)
    }

    pub fn list_context_pins_for_node(
        &self,
        workspace_id: &WorkspaceId,
        project_id: Option<&ProjectId>,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Result<Vec<PinItem>, CaptainError> {
        let conn = self.read_conn();
        let sql = format!(
            "SELECT {PIN_SELECT_COLS} FROM pins
             WHERE workspace_id = ?1
               AND include_in_agent_context = 1
               AND (?4 IS NULL OR scope = 'worker' OR visible_to_crewmates = 1)
               AND (
                 scope = 'global'
                 OR (scope = 'project' AND ?2 IS NOT NULL AND project_id = ?2)
                 OR (scope = 'mission' AND mission_id = ?3)
                 OR (scope = 'worker' AND ?4 IS NOT NULL AND mission_id = ?3 AND worker_id = ?4)
               )
             ORDER BY
               CASE scope
                 WHEN 'global' THEN 0
                 WHEN 'project' THEN 1
                 WHEN 'mission' THEN 2
                 WHEN 'worker' THEN 3
                 ELSE 4
               END ASC,
               updated_at DESC,
               id ASC"
        );
        let mut stmt = conn.prepare(&sql).map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    workspace_id.as_str(),
                    project_id.map(ProjectId::as_str),
                    mission_id.as_str(),
                    worker_id.map(WorkerId::as_str),
                ],
                map_pin_row,
            )
            .map_err(map_sql_err)?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helmroom_core::provider::ProviderPlan;

    fn create_mission_pin(store: &CaptainStore, actor: &Principal, mid: &MissionId) -> PinItem {
        store
            .create_pin(
                actor,
                &CreatePinRequest {
                    scope: PinScope::Mission,
                    mission_id: Some(mid.clone()),
                    title: "Standing rule".into(),
                    body: Some("Keep this".into()),
                    ..Default::default()
                },
            )
            .expect("create visible mission pin")
    }

    fn assert_forbidden(store: &CaptainStore, actor: &Principal, pin: &PinItem) {
        let edit = UpdatePinRequest {
            title: Some("Replacement".into()),
            ..Default::default()
        };
        for err in [
            store
                .update_pin(actor, &pin.id, &edit)
                .expect_err("edit denied"),
            store.delete_pin(actor, &pin.id).expect_err("delete denied"),
        ] {
            assert_eq!(err.code, ErrorCode::Forbidden);
        }
        assert_eq!(store.get_pin(actor, &pin.id).expect("unchanged"), *pin);
    }

    fn edit_and_delete(store: &CaptainStore, actor: &Principal, pin: &PinItem) {
        let edit = UpdatePinRequest {
            title: Some("Updated".into()),
            ..Default::default()
        };
        let edited = store.update_pin(actor, &pin.id, &edit).expect("edit");
        assert_eq!(edited.title, "Updated");
        assert_eq!(edited.pinned_by, pin.pinned_by);
        assert_eq!(store.delete_pin(actor, &pin.id).expect("delete"), edited);
        assert_eq!(
            store.get_pin(actor, &pin.id).expect_err("gone").code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn visible_mission_pins_require_ownership_or_crew_authority() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = CaptainStore::open(tmp.path().join("pins.db")).expect("store");
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "local");
        let mission = |name| {
            store
                .create_mission(&op, name, "goal", "", "main", ProviderPlan::Claude)
                .expect("mission")
                .id
        };
        let mid = mission("First");
        let mut captain = Principal::captain(ws.clone(), "cap", mid.clone());
        captain.token_id = None;
        let worker = |name, mission: &MissionId| {
            let w = store
                .spawn_worker(&op, mission, name, "work", ProviderPlan::Claude)
                .expect("worker");
            let mut actor = Principal::worker(ws.clone(), name, mission.clone(), w.id);
            actor.token_id = None;
            actor
        };
        let first = worker("First", &mid);
        let second = worker("Second", &mid);
        let external = Principal::external_agent(
            ws.clone(),
            "external",
            "agent:external",
            Scope::external_agent_scopes(),
        );
        let external = Principal {
            token_id: None,
            ..external
        };
        let system = Principal {
            actor_type: ActorType::System,
            actor_id: "system:service".into(),
            ..op.clone()
        };

        for id in [
            "local",
            "operator:dub",
            "system:service",
            "legacy",
            "worker:",
            "captain:unknown",
        ] {
            let creator = Principal::operator(ws.clone(), id);
            let pin = create_mission_pin(&store, &creator, &mid);
            assert_forbidden(&store, &captain, &pin);
            assert_forbidden(&store, &first, &pin);
            assert_forbidden(&store, &external, &pin);
            edit_and_delete(&store, &op, &pin);
        }
        let protected = create_mission_pin(&store, &system, &mid);
        assert_forbidden(&store, &captain, &protected);
        edit_and_delete(&store, &system, &protected);

        let cap_pin = create_mission_pin(&store, &captain, &mid);
        assert_eq!(cap_pin.pinned_by, captain.actor_id);
        assert_forbidden(&store, &first, &cap_pin);
        edit_and_delete(&store, &captain, &cap_pin);

        let own = create_mission_pin(&store, &first, &mid);
        assert_eq!(own.pinned_by, first.actor_id);
        assert_forbidden(&store, &second, &own);
        let mismatched = Principal {
            actor_id: second.actor_id,
            ..first.clone()
        };
        assert_forbidden(&store, &mismatched, &own);
        let unscoped = Principal {
            worker_scope: None,
            ..first.clone()
        };
        assert_forbidden(&store, &unscoped, &own);
        edit_and_delete(&store, &first, &own);
        for manager in [&captain, &op, &system] {
            edit_and_delete(&store, manager, &create_mission_pin(&store, &first, &mid));
        }
        edit_and_delete(&store, &op, &create_mission_pin(&store, &captain, &mid));

        let other_mid = mission("Other");
        let other_worker = worker("Other", &other_mid);
        let other_pin = create_mission_pin(&store, &other_worker, &other_mid);
        let moved = store
            .update_pin(
                &op,
                &other_pin.id,
                &UpdatePinRequest {
                    mission_id: Some(mid.clone()),
                    ..Default::default()
                },
            )
            .expect("operator moves pin into first mission");
        assert_forbidden(&store, &captain, &moved);
        assert_forbidden(&store, &first, &moved);

        let collision = Principal::operator(ws, &first.actor_id);
        let human = create_mission_pin(&store, &collision, &mid);
        assert_ne!(human.pinned_by, first.actor_id);
        assert_forbidden(&store, &first, &human);
        assert_forbidden(&store, &captain, &human);
    }
}
