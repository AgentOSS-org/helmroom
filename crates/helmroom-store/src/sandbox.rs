//! Storage for MicroVM sandbox profiles, the VMs started from them, and who runs in which.

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::Timestamp;
use helmroom_core::contract::UpdateMissionSandboxPolicyRequest;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::sandbox::{
    CreateSandboxProfileRequest, MAX_SANDBOX_PROFILES_PER_WORKSPACE, SandboxCapabilities,
    SandboxInstance, SandboxInstanceId, SandboxKind, SandboxProfile, SandboxProfileId,
    SandboxState, SandboxTopology, UpdateSandboxProfileRequest, validate_sandbox_auth_env_var,
    validate_sandbox_cli_command, validate_sandbox_extra_config, validate_sandbox_profile_fields,
    validate_sandbox_profile_name, validate_synced_rel_path,
};
use helmroom_core::types::{MissionId, Worker, WorkerId, WorkspaceId};
use helmroom_core::{Mission, MissionSandboxPolicy, SandboxPolicyMode};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::Path;
use uuid::Uuid;

use crate::db::{
    CaptainStore, insert_audit_tx, insert_event_tx, map_sql_err, parse_stored_sandbox_profile_id,
};
use crate::scoped_fs::{ScopedDir, ScopedFsError};

pub(crate) fn decode_policy(
    json: &str,
    legacy: Option<&str>,
    local: bool,
) -> Result<MissionSandboxPolicy, CaptainError> {
    if json.is_empty() {
        let mut policy = MissionSandboxPolicy::default();
        if let Some(raw) = legacy {
            if local {
                policy.mode = SandboxPolicyMode::Off;
            } else {
                policy.mode = SandboxPolicyMode::On;
                policy.profile_ids.push(SandboxProfileId::parse(raw)?);
            }
        }
        return Ok(policy);
    }
    let policy: MissionSandboxPolicy = serde_json::from_str(json).map_err(|_| {
        CaptainError::new(
            ErrorCode::Internal,
            "Cannot read the saved sandbox policy.",
            "Repair this Captain's sandbox settings before running a turn.",
        )
    })?;
    policy.validate()?;
    Ok(policy)
}

const PROFILE_SELECT_COLS: &str = "id, workspace_id, name, kind, endpoint_url, auth_env_var, cli_command, secret_sealed IS NOT NULL, default_image, default_vcpu, default_memory_mib, default_disk_gib, idle_pause_secs, ttl_secs, topology, network_isolated, callback_url, extra_config_json, enabled, is_default, capabilities_json, last_probe_ok, last_probe_detail, last_probed_at, created_at, updated_at";

const INSTANCE_SELECT_COLS: &str = "id, workspace_id, profile_id, mission_id, worker_id, provider_kind, provider_vm_id, provider_vm_name, state, preview_url, vcpu, memory_mib, disk_gib, last_error, last_active_at, created_at, updated_at, forked_from, detached";

/// What to do with a profile's stored credential during an update.
#[derive(Debug, Clone, Copy)]
pub enum SandboxSecretChange<'a> {
    Keep,
    Clear,
    /// Replace it with this already encrypted value.
    Set(&'a [u8]),
}

/// What a probe found just before a profile was saved. It is stored on the new row in the same write.
#[derive(Debug, Clone, Copy)]
pub struct VerifiedSandboxProbe<'a> {
    /// What the provider answered, already scrubbed of the credential.
    pub detail: &'a str,
    /// What the driver said it can do. Kept only for a `custom_cli` profile.
    pub capabilities: Option<SandboxCapabilities>,
}

/// A VM that was just started and has no row yet.
#[derive(Debug, Clone)]
pub struct NewSandboxInstance {
    pub workspace_id: WorkspaceId,
    pub profile_id: SandboxProfileId,
    pub mission_id: MissionId,
    pub worker_id: Option<WorkerId>,
    pub provider_kind: SandboxKind,
    pub provider_vm_id: String,
    pub provider_vm_name: String,
    pub state: SandboxState,
    pub preview_url: Option<String>,
    pub vcpu: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_gib: Option<u64>,
    /// The sandbox this one was copied from.
    pub forked_from: Option<SandboxInstanceId>,
    /// True for a copy no agent runs in.
    pub detached: bool,
}

/// What a provider reported about a VM, written over the stored row.
#[derive(Debug, Clone, Default)]
pub struct SandboxInstanceUpdate {
    pub state: Option<SandboxState>,
    pub provider_vm_id: Option<String>,
    pub provider_vm_name: Option<String>,
    /// `Some(None)` clears the preview address.
    pub preview_url: Option<Option<String>>,
    pub vcpu: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_gib: Option<u64>,
    /// `Some(None)` clears the last error.
    pub last_error: Option<Option<String>>,
    pub touch_activity: bool,
}

/// Only a signed-in human administrator, or the daemon itself, may manage sandbox profiles.
// why: a profile names a program to run on the host or an address that receives a credential, so an agent that could write one could run arbitrary commands or read the secret
pub fn require_sandbox_admin(principal: &Principal) -> Result<(), CaptainError> {
    if principal.actor_type == ActorType::System {
        return Ok(());
    }
    if principal.actor_type != ActorType::Operator
        || !principal.scopes.contains(&Scope::AdminTokens)
    {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only a human administrator may manage sandbox profiles.",
            "Sign in as a human operator or authenticate with an operator admin token.",
        ));
    }
    Ok(())
}

fn is_human_or_system(principal: &Principal) -> bool {
    matches!(
        principal.actor_type,
        ActorType::Operator | ActorType::System
    )
}

fn not_found_profile(id: &SandboxProfileId) -> CaptainError {
    CaptainError::new(
        ErrorCode::NotFound,
        format!("Sandbox profile '{}' not found.", id.as_str()),
        "Run `helmroom sandbox profile list --json` to see the configured profiles.",
    )
}

/// What still points at a profile, naming only what there is: `1 project and 2 VMs`.
fn profile_users(projects: i64, missions: i64, workers: i64, instances: i64) -> String {
    let counted = |n: i64, one: &str, many: &str| {
        (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
    };
    let parts: Vec<String> = [
        counted(projects, "project", "projects"),
        counted(missions, "Captain", "Captains"),
        counted(workers, "crewmate", "crewmates"),
        counted(instances, "VM", "VMs"),
    ]
    .into_iter()
    .flatten()
    .collect();
    match parts.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn not_found_instance(id: &SandboxInstanceId) -> CaptainError {
    CaptainError::new(
        ErrorCode::NotFound,
        format!("Sandbox '{}' not found.", id.as_str()),
        "Run `helmroom sandbox list --json` to see the running sandboxes.",
    )
}

fn to_i64(value: Option<u64>) -> Option<i64> {
    value.and_then(|v| i64::try_from(v).ok())
}

fn to_u64(value: Option<i64>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

fn to_u32(value: Option<i64>) -> Option<u32> {
    value.and_then(|v| u32::try_from(v).ok())
}

fn map_profile_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<SandboxProfile, CaptainError>> {
    let id_s: String = r.get(0)?;
    let ws_s: String = r.get(1)?;
    let name: String = r.get(2)?;
    let kind_s: String = r.get(3)?;
    let endpoint_url: String = r.get(4)?;
    let auth_env_var: String = r.get(5)?;
    let cli_command: String = r.get(6)?;
    let has_secret: bool = r.get(7)?;
    let default_image: String = r.get(8)?;
    let default_vcpu: Option<i64> = r.get(9)?;
    let default_memory_mib: Option<i64> = r.get(10)?;
    let default_disk_gib: Option<i64> = r.get(11)?;
    let idle_pause_secs: Option<i64> = r.get(12)?;
    let ttl_secs: Option<i64> = r.get(13)?;
    let topology_s: String = r.get(14)?;
    let network_isolated: bool = r.get(15)?;
    let callback_url: String = r.get(16)?;
    let extra_config_json: String = r.get(17)?;
    let enabled: bool = r.get(18)?;
    let is_default: bool = r.get(19)?;
    let capabilities_json: Option<String> = r.get(20)?;
    let last_probe_ok: Option<bool> = r.get(21)?;
    let last_probe_detail: String = r.get(22)?;
    let last_probed_at: Option<i64> = r.get(23)?;
    let created: i64 = r.get(24)?;
    let updated: i64 = r.get(25)?;
    Ok((|| {
        let kind = SandboxKind::parse(&kind_s)?;
        // why: only a custom driver states its own abilities; a stored value must never widen a built-in kind
        let capabilities = match (kind, capabilities_json.as_deref()) {
            (SandboxKind::CustomCli, Some(raw)) => {
                serde_json::from_str(raw).unwrap_or(SandboxCapabilities::NONE)
            }
            _ => SandboxCapabilities::for_kind(kind),
        };
        Ok(SandboxProfile {
            id: SandboxProfileId::parse(&id_s)?,
            workspace_id: WorkspaceId::parse(&ws_s)?,
            name,
            kind,
            has_secret,
            endpoint_url,
            auth_env_var,
            cli_command,
            default_image,
            default_vcpu: to_u32(default_vcpu),
            default_memory_mib: to_u64(default_memory_mib),
            default_disk_gib: to_u64(default_disk_gib),
            idle_pause_secs: to_u64(idle_pause_secs),
            ttl_secs: to_u64(ttl_secs),
            topology: SandboxTopology::parse(&topology_s).unwrap_or_default(),
            network_isolated,
            callback_url,
            extra_config_json,
            enabled,
            is_default,
            capabilities,
            last_probe_ok,
            last_probe_detail,
            last_probed_at: last_probed_at.map(Timestamp::from_unix_secs),
            created_at: Timestamp::from_unix_secs(created),
            updated_at: Timestamp::from_unix_secs(updated),
        })
    })())
}

fn map_instance_row(
    r: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<SandboxInstance, CaptainError>> {
    let id_s: String = r.get(0)?;
    let ws_s: String = r.get(1)?;
    let profile_s: String = r.get(2)?;
    let mission_s: String = r.get(3)?;
    let worker_s: Option<String> = r.get(4)?;
    let kind_s: String = r.get(5)?;
    let provider_vm_id: String = r.get(6)?;
    let provider_vm_name: String = r.get(7)?;
    let state_s: String = r.get(8)?;
    let preview_url: Option<String> = r.get(9)?;
    let vcpu: Option<i64> = r.get(10)?;
    let memory_mib: Option<i64> = r.get(11)?;
    let disk_gib: Option<i64> = r.get(12)?;
    let last_error: Option<String> = r.get(13)?;
    let last_active_at: Option<i64> = r.get(14)?;
    let created: i64 = r.get(15)?;
    let updated: i64 = r.get(16)?;
    let forked_from: Option<String> = r.get(17)?;
    let detached: i64 = r.get(18)?;
    Ok((|| {
        Ok(SandboxInstance {
            id: SandboxInstanceId::parse(&id_s)?,
            workspace_id: WorkspaceId::parse(&ws_s)?,
            profile_id: SandboxProfileId::parse(&profile_s)?,
            mission_id: MissionId::parse(&mission_s)?,
            worker_id: worker_s.as_deref().map(WorkerId::parse).transpose()?,
            provider_kind: SandboxKind::parse(&kind_s)?,
            provider_vm_id,
            provider_vm_name,
            state: SandboxState::parse(&state_s)?,
            preview_url,
            vcpu: to_u32(vcpu),
            memory_mib: to_u64(memory_mib),
            disk_gib: to_u64(disk_gib),
            last_error,
            last_active_at: last_active_at.map(Timestamp::from_unix_secs),
            // why: lineage is a note for people, so a value that no longer parses is dropped instead of failing the read
            forked_from: forked_from
                .as_deref()
                .and_then(|raw| SandboxInstanceId::parse(raw).ok()),
            detached: detached != 0,
            created_at: Timestamp::from_unix_secs(created),
            updated_at: Timestamp::from_unix_secs(updated),
        })
    })())
}

fn load_profile(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    id: &SandboxProfileId,
) -> Result<SandboxProfile, CaptainError> {
    conn.query_row(
        &format!(
            "SELECT {PROFILE_SELECT_COLS} FROM sandbox_profiles WHERE workspace_id = ?1 AND id = ?2"
        ),
        params![workspace_id.as_str(), id.as_str()],
        map_profile_row,
    )
    .optional()
    .map_err(map_sql_err)?
    .ok_or_else(|| not_found_profile(id))?
}

fn load_instance(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    id: &SandboxInstanceId,
) -> Result<SandboxInstance, CaptainError> {
    conn.query_row(
        &format!(
            "SELECT {INSTANCE_SELECT_COLS} FROM sandbox_instances WHERE workspace_id = ?1 AND id = ?2"
        ),
        params![workspace_id.as_str(), id.as_str()],
        map_instance_row,
    )
    .optional()
    .map_err(map_sql_err)?
    .ok_or_else(|| not_found_instance(id))?
}

/// Checks that `principal` may put an agent, Captain or project into `profile_id`.
///
/// Agents may pick an enabled remote profile when they create something. Changing an existing
/// assignment, or choosing a profile that runs on the Helmroom host, is left to humans.
// why: an agent inside a VM must not be able to move itself, or what it spawns, back onto the host
pub(crate) fn authorize_sandbox_assignment(
    conn: &Connection,
    principal: &Principal,
    profile_id: Option<&SandboxProfileId>,
    changes_existing: bool,
) -> Result<(), CaptainError> {
    let human = is_human_or_system(principal);
    if changes_existing && !human {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only a human operator may change which sandbox an existing project, Captain or crewmate runs in.",
            "Ask a human operator to change the sandbox assignment.",
        ));
    }
    let Some(id) = profile_id else {
        return Ok(());
    };
    let profile = load_profile(conn, &principal.workspace_id, id)?;
    if !profile.enabled {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Sandbox profile '{}' is disabled.", profile.name),
            "Enable the profile, or pick another one from `helmroom sandbox profile list`.",
        ));
    }
    if profile.kind.is_local() && !human {
        return Err(CaptainError::new(
            ErrorCode::Forbidden,
            "Only a human operator may assign a profile that runs on the Helmroom host.",
            "Pick a remote sandbox profile, or ask a human operator.",
        ));
    }
    Ok(())
}

/// The text fields of a new profile, checked and trimmed as they will be stored.
struct NewProfileFields {
    name: String,
    auth_env_var: String,
    cli_command: String,
    extra_config_json: String,
}

/// Checks every field of a new profile. Nothing is read from the database and nothing is written.
fn validate_new_profile(
    req: &CreateSandboxProfileRequest,
) -> Result<NewProfileFields, CaptainError> {
    let name = validate_sandbox_profile_name(&req.name)?;
    let auth_env_var = validate_sandbox_auth_env_var(&req.auth_env_var)?;
    let cli_command = validate_sandbox_cli_command(req.kind, &req.cli_command)?;
    let extra_config_json = validate_sandbox_extra_config(&req.extra_config_json)?;
    validate_sandbox_profile_fields(
        req.kind,
        &req.endpoint_url,
        &req.callback_url,
        &req.default_image,
        req.default_vcpu,
        req.default_memory_mib,
        req.default_disk_gib,
        req.idle_pause_secs,
        req.ttl_secs,
    )?;
    Ok(NewProfileFields {
        name,
        auth_env_var,
        cli_command,
        extra_config_json,
    })
}

/// Refuses a new profile when the workspace is full or the name is taken.
fn ensure_room_for_profile(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    name: &str,
) -> Result<(), CaptainError> {
    let existing: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sandbox_profiles WHERE workspace_id = ?1",
            params![workspace_id.as_str()],
            |r| r.get(0),
        )
        .map_err(map_sql_err)?;
    if usize::try_from(existing).unwrap_or(usize::MAX) >= MAX_SANDBOX_PROFILES_PER_WORKSPACE {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            format!(
                "A workspace can hold at most {MAX_SANDBOX_PROFILES_PER_WORKSPACE} sandbox profiles."
            ),
            "Remove a profile you no longer use with `helmroom sandbox profile remove <id>`.",
        ));
    }
    let name_taken: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sandbox_profiles WHERE workspace_id = ?1 AND name = ?2 COLLATE NOCASE)",
            params![workspace_id.as_str(), name],
            |r| r.get(0),
        )
        .map_err(map_sql_err)?;
    if name_taken {
        return Err(CaptainError::new(
            ErrorCode::Conflict,
            format!("A sandbox profile named '{name}' already exists."),
            "Pick another name, or update the existing profile.",
        ));
    }
    Ok(())
}

fn clear_other_defaults(
    conn: &Connection,
    workspace_id: &WorkspaceId,
    keep: &SandboxProfileId,
    now: i64,
) -> Result<(), CaptainError> {
    conn.execute(
        "UPDATE sandbox_profiles SET is_default = 0, updated_at = ?3 WHERE workspace_id = ?1 AND id != ?2 AND is_default = 1",
        params![workspace_id.as_str(), keep.as_str(), now],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

impl CaptainStore {
    pub fn new_sandbox_profile_id(&self) -> Result<SandboxProfileId, CaptainError> {
        let raw = Uuid::new_v4().simple().to_string();
        SandboxProfileId::parse(&format!("sbx-{}", &raw[..12]))
    }

    /// Whether any sandbox profile exists at all, so that hosts without one skip every sandbox lookup.
    #[must_use]
    pub fn has_any_sandbox_profile(&self) -> bool {
        self.read_conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM sandbox_profiles)", [], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap_or(true)
    }

    pub fn list_sandbox_profiles(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Result<Vec<SandboxProfile>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {PROFILE_SELECT_COLS} FROM sandbox_profiles WHERE workspace_id = ?1 ORDER BY created_at ASC, rowid ASC"
            ))
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(params![workspace_id.as_str()], map_profile_row)
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    pub fn get_sandbox_profile(
        &self,
        workspace_id: &WorkspaceId,
        id: &SandboxProfileId,
    ) -> Result<SandboxProfile, CaptainError> {
        load_profile(&self.read_conn(), workspace_id, id)
    }

    /// Checks a new profile exactly as `create_sandbox_profile` will and returns it as it would be stored. Nothing is written.
    // why: a profile that is verified before it is saved must be refused for a bad field, a full workspace or a taken name before its provider is contacted, and the provider must be asked with the very values that get saved
    pub fn check_new_sandbox_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
        req: &CreateSandboxProfileRequest,
    ) -> Result<SandboxProfile, CaptainError> {
        require_sandbox_admin(principal)?;
        let fields = validate_new_profile(req)?;
        ensure_room_for_profile(&self.read_conn(), &principal.workspace_id, &fields.name)?;
        let now = self.clock.now();
        Ok(SandboxProfile {
            id: id.clone(),
            workspace_id: principal.workspace_id.clone(),
            name: fields.name,
            kind: req.kind,
            has_secret: !req.secret_value.trim().is_empty(),
            endpoint_url: req.endpoint_url.trim().to_string(),
            auth_env_var: fields.auth_env_var,
            cli_command: fields.cli_command,
            default_image: req.default_image.trim().to_string(),
            default_vcpu: req.default_vcpu,
            default_memory_mib: req.default_memory_mib,
            default_disk_gib: req.default_disk_gib,
            idle_pause_secs: req.idle_pause_secs,
            ttl_secs: req.ttl_secs,
            topology: req.topology,
            network_isolated: req.network_isolated,
            callback_url: req.callback_url.trim().to_string(),
            extra_config_json: fields.extra_config_json,
            enabled: req.enabled.unwrap_or(true),
            is_default: req.is_default,
            capabilities: SandboxCapabilities::for_kind(req.kind),
            last_probe_ok: None,
            last_probe_detail: String::new(),
            last_probed_at: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// Saves a new profile. `sealed_secret` is the credential, already encrypted by the caller.
    pub fn create_sandbox_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
        req: &CreateSandboxProfileRequest,
        sealed_secret: Option<&[u8]>,
    ) -> Result<SandboxProfile, CaptainError> {
        self.insert_sandbox_profile(principal, id, req, sealed_secret, None)
    }

    /// Saves a new profile whose provider was just reached, and stores what that probe found on it in the same write.
    // why: the row and its probe result land together or not at all, so no reader ever sees a verified profile that looks unprobed
    pub fn create_verified_sandbox_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
        req: &CreateSandboxProfileRequest,
        sealed_secret: Option<&[u8]>,
        probe: VerifiedSandboxProbe<'_>,
    ) -> Result<SandboxProfile, CaptainError> {
        self.insert_sandbox_profile(principal, id, req, sealed_secret, Some(probe))
    }

    fn insert_sandbox_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
        req: &CreateSandboxProfileRequest,
        sealed_secret: Option<&[u8]>,
        probe: Option<VerifiedSandboxProbe<'_>>,
    ) -> Result<SandboxProfile, CaptainError> {
        require_sandbox_admin(principal)?;
        let NewProfileFields {
            name,
            auth_env_var,
            cli_command,
            extra_config_json,
        } = validate_new_profile(req)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        ensure_room_for_profile(&tx, &principal.workspace_id, &name)?;
        tx.execute(
            "INSERT INTO sandbox_profiles (id, workspace_id, name, kind, endpoint_url, auth_env_var, cli_command, secret_sealed, default_image, default_vcpu, default_memory_mib, default_disk_gib, idle_pause_secs, ttl_secs, topology, network_isolated, callback_url, extra_config_json, enabled, is_default, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?21)",
            params![
                id.as_str(),
                principal.workspace_id.as_str(),
                name,
                req.kind.as_str(),
                req.endpoint_url.trim(),
                auth_env_var,
                cli_command,
                sealed_secret,
                req.default_image.trim(),
                req.default_vcpu,
                to_i64(req.default_memory_mib),
                to_i64(req.default_disk_gib),
                to_i64(req.idle_pause_secs),
                to_i64(req.ttl_secs),
                req.topology.as_str(),
                req.network_isolated,
                req.callback_url.trim(),
                extra_config_json,
                req.enabled.unwrap_or(true),
                req.is_default,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        if req.is_default {
            clear_other_defaults(&tx, &principal.workspace_id, id, now.unix_secs())?;
        }
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.profile.create",
            id.as_str(),
            &format!("{} ({})", name, req.kind.as_str()),
            now,
        )?;
        if let Some(probe) = probe {
            // why: only a custom driver states its own abilities; every built-in kind keeps its fixed matrix
            let capabilities_json = match (req.kind, probe.capabilities) {
                (SandboxKind::CustomCli, Some(caps)) => serde_json::to_string(&caps).ok(),
                _ => None,
            };
            let detail: String = probe.detail.chars().take(512).collect();
            tx.execute(
                "UPDATE sandbox_profiles SET last_probe_ok = 1, last_probe_detail = ?3, last_probed_at = ?4, capabilities_json = ?5 WHERE workspace_id = ?1 AND id = ?2",
                params![
                    principal.workspace_id.as_str(),
                    id.as_str(),
                    detail,
                    now.unix_secs(),
                    capabilities_json,
                ],
            )
            .map_err(map_sql_err)?;
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "sandbox.profile.probe",
                id.as_str(),
                "Probe succeeded",
                now,
            )?;
        }
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.profile.created",
            &format!("Added sandbox profile {name}"),
            now,
        )?;
        let profile = load_profile(&tx, &principal.workspace_id, id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(profile)
    }

    pub fn update_sandbox_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
        req: &UpdateSandboxProfileRequest,
        secret: SandboxSecretChange<'_>,
    ) -> Result<SandboxProfile, CaptainError> {
        require_sandbox_admin(principal)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let current = load_profile(&tx, &principal.workspace_id, id)?;
        let name = match &req.name {
            Some(raw) => validate_sandbox_profile_name(raw)?,
            None => current.name.clone(),
        };
        let auth_env_var = match &req.auth_env_var {
            Some(raw) => validate_sandbox_auth_env_var(raw)?,
            None => current.auth_env_var.clone(),
        };
        let cli_command = match &req.cli_command {
            Some(raw) => validate_sandbox_cli_command(current.kind, raw)?,
            None => current.cli_command.clone(),
        };
        let extra_config_json = match &req.extra_config_json {
            Some(raw) => validate_sandbox_extra_config(raw)?,
            None => current.extra_config_json.clone(),
        };
        let endpoint_url = req
            .endpoint_url
            .as_deref()
            .map_or(current.endpoint_url.as_str(), str::trim)
            .to_string();
        let callback_url = req
            .callback_url
            .as_deref()
            .map_or(current.callback_url.as_str(), str::trim)
            .to_string();
        let default_image = req
            .default_image
            .as_deref()
            .map_or(current.default_image.as_str(), str::trim)
            .to_string();
        let default_vcpu = req.default_vcpu.unwrap_or(current.default_vcpu);
        let default_memory_mib = req.default_memory_mib.unwrap_or(current.default_memory_mib);
        let default_disk_gib = req.default_disk_gib.unwrap_or(current.default_disk_gib);
        let idle_pause_secs = req.idle_pause_secs.unwrap_or(current.idle_pause_secs);
        let ttl_secs = req.ttl_secs.unwrap_or(current.ttl_secs);
        validate_sandbox_profile_fields(
            current.kind,
            &endpoint_url,
            &callback_url,
            &default_image,
            default_vcpu,
            default_memory_mib,
            default_disk_gib,
            idle_pause_secs,
            ttl_secs,
        )?;
        if name != current.name {
            let name_taken: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sandbox_profiles WHERE workspace_id = ?1 AND name = ?2 COLLATE NOCASE AND id != ?3)",
                    params![principal.workspace_id.as_str(), name, id.as_str()],
                    |r| r.get(0),
                )
                .map_err(map_sql_err)?;
            if name_taken {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    format!("A sandbox profile named '{name}' already exists."),
                    "Pick another name.",
                ));
            }
        }
        let topology = req.topology.unwrap_or(current.topology);
        let network_isolated = req.network_isolated.unwrap_or(current.network_isolated);
        let enabled = req.enabled.unwrap_or(current.enabled);
        let is_default = req.is_default.unwrap_or(current.is_default);
        // why: a new address or program is a different backend, so what the old one reported no longer holds
        let backend_changed = endpoint_url != current.endpoint_url
            || cli_command != current.cli_command
            || !matches!(secret, SandboxSecretChange::Keep);
        tx.execute(
            "UPDATE sandbox_profiles SET name = ?3, endpoint_url = ?4, auth_env_var = ?5, cli_command = ?6, default_image = ?7, default_vcpu = ?8, default_memory_mib = ?9, default_disk_gib = ?10, idle_pause_secs = ?11, ttl_secs = ?12, topology = ?13, network_isolated = ?14, callback_url = ?15, extra_config_json = ?16, enabled = ?17, is_default = ?18, updated_at = ?19 WHERE workspace_id = ?1 AND id = ?2",
            params![
                principal.workspace_id.as_str(),
                id.as_str(),
                name,
                endpoint_url,
                auth_env_var,
                cli_command,
                default_image,
                default_vcpu,
                to_i64(default_memory_mib),
                to_i64(default_disk_gib),
                to_i64(idle_pause_secs),
                to_i64(ttl_secs),
                topology.as_str(),
                network_isolated,
                callback_url,
                extra_config_json,
                enabled,
                is_default,
                now.unix_secs(),
            ],
        )
        .map_err(map_sql_err)?;
        match secret {
            SandboxSecretChange::Keep => {}
            SandboxSecretChange::Clear => {
                tx.execute(
                    "UPDATE sandbox_profiles SET secret_sealed = NULL WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), id.as_str()],
                )
                .map_err(map_sql_err)?;
            }
            SandboxSecretChange::Set(sealed) => {
                tx.execute(
                    "UPDATE sandbox_profiles SET secret_sealed = ?3 WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), id.as_str(), sealed],
                )
                .map_err(map_sql_err)?;
            }
        }
        if backend_changed {
            tx.execute(
                "UPDATE sandbox_profiles SET capabilities_json = NULL, last_probe_ok = NULL, last_probe_detail = '', last_probed_at = NULL WHERE workspace_id = ?1 AND id = ?2",
                params![principal.workspace_id.as_str(), id.as_str()],
            )
            .map_err(map_sql_err)?;
        }
        if is_default {
            clear_other_defaults(&tx, &principal.workspace_id, id, now.unix_secs())?;
        }
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.profile.update",
            id.as_str(),
            &name,
            now,
        )?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.profile.updated",
            &format!("Changed sandbox profile {name}"),
            now,
        )?;
        let profile = load_profile(&tx, &principal.workspace_id, id)?;
        tx.commit().map_err(map_sql_err)?;
        Ok(profile)
    }

    /// Removes a profile that nothing runs in and nothing is assigned to.
    pub fn delete_sandbox_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
    ) -> Result<(), CaptainError> {
        require_sandbox_admin(principal)?;
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        let profile = load_profile(&tx, &principal.workspace_id, id)?;
        let count = |sql: &str| -> Result<i64, CaptainError> {
            tx.query_row(sql, params![id.as_str()], |r| r.get(0))
                .map_err(map_sql_err)
        };
        let instances = count("SELECT COUNT(*) FROM sandbox_instances WHERE profile_id = ?1")?;
        let projects = count("SELECT COUNT(*) FROM projects WHERE sandbox_profile_id = ?1")?;
        let missions = count("SELECT COUNT(*) FROM missions WHERE sandbox_profile_id = ?1
            OR EXISTS (SELECT 1 FROM json_each(NULLIF(sandbox_policy_json, ''), '$.profile_ids') WHERE value = ?1)")?;
        let workers = count("SELECT COUNT(*) FROM workers WHERE sandbox_profile_id = ?1")?;
        if instances + projects + missions + workers > 0 {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Sandbox profile '{}' is still in use by {}.",
                    profile.name,
                    profile_users(projects, missions, workers, instances)
                ),
                "Move them to another profile and destroy its VMs first, then delete it.",
            ));
        }
        tx.execute(
            "DELETE FROM sandbox_profiles WHERE workspace_id = ?1 AND id = ?2",
            params![principal.workspace_id.as_str(), id.as_str()],
        )
        .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.profile.delete",
            id.as_str(),
            &profile.name,
            now,
        )?;
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            None,
            None,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.profile.deleted",
            &format!("Removed sandbox profile {}", profile.name),
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    /// The encrypted credential of a profile, for the daemon's own drivers only.
    ///
    /// Nothing that answers an API, CLI or MCP request may return or log this value.
    pub fn sandbox_profile_sealed_secret_internal(
        &self,
        workspace_id: &WorkspaceId,
        id: &SandboxProfileId,
    ) -> Result<Option<Vec<u8>>, CaptainError> {
        self.read_conn()
            .query_row(
                "SELECT secret_sealed FROM sandbox_profiles WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), id.as_str()],
                |r| r.get::<_, Option<Vec<u8>>>(0),
            )
            .optional()
            .map_err(map_sql_err)?
            .ok_or_else(|| not_found_profile(id))
    }

    /// Stores what a probe found. `capabilities` is kept only for a `custom_cli` profile.
    pub fn record_sandbox_probe(
        &self,
        workspace_id: &WorkspaceId,
        id: &SandboxProfileId,
        ok: bool,
        detail: &str,
        capabilities: Option<SandboxCapabilities>,
    ) -> Result<SandboxProfile, CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        let current = load_profile(&conn, workspace_id, id)?;
        let capabilities_json = match (current.kind, capabilities) {
            (SandboxKind::CustomCli, Some(caps)) => serde_json::to_string(&caps).ok(),
            _ => None,
        };
        let detail: String = detail.chars().take(512).collect();
        conn.execute(
            "UPDATE sandbox_profiles SET last_probe_ok = ?3, last_probe_detail = ?4, last_probed_at = ?5, capabilities_json = COALESCE(?6, capabilities_json) WHERE workspace_id = ?1 AND id = ?2",
            params![workspace_id.as_str(), id.as_str(), ok, detail, now, capabilities_json],
        )
        .map_err(map_sql_err)?;
        load_profile(&conn, workspace_id, id)
    }

    /// Sets or clears the sandbox override of one crewmate.
    pub fn set_worker_sandbox_profile(
        &self,
        principal: &Principal,
        worker_id: &WorkerId,
        profile_id: Option<&SandboxProfileId>,
        changes_existing: bool,
    ) -> Result<Worker, CaptainError> {
        let now = self.clock.now();
        {
            let mut conn = self.conn.lock();
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sql_err)?;
            authorize_sandbox_assignment(&tx, principal, profile_id, changes_existing)?;
            let changed = tx
                .execute(
                    "UPDATE workers SET sandbox_profile_id = ?3, updated_at = ?4 WHERE workspace_id = ?1 AND id = ?2",
                    params![
                        principal.workspace_id.as_str(),
                        worker_id.as_str(),
                        profile_id.map(SandboxProfileId::as_str),
                        now.unix_secs(),
                    ],
                )
                .map_err(map_sql_err)?;
            if changed == 0 {
                return Err(CaptainError::new(
                    ErrorCode::NotFound,
                    format!("Crewmate '{}' not found.", worker_id.as_str()),
                    "Run `helmroom crewmate list` to see valid crewmate IDs.",
                ));
            }
            insert_audit_tx(
                &tx,
                &principal.workspace_id,
                principal.actor_type,
                &principal.actor_id,
                "sandbox.assign.worker",
                worker_id.as_str(),
                profile_id.map_or("inherit", SandboxProfileId::as_str),
                now,
            )?;
            let mission_id = tx
                .query_row(
                    "SELECT mission_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                    params![principal.workspace_id.as_str(), worker_id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(map_sql_err)?
                .and_then(|raw| MissionId::parse(&raw).ok());
            // why: the console reloads a crewmate on this kind
            insert_event_tx(
                &tx,
                &principal.workspace_id,
                mission_id.as_ref(),
                Some(worker_id),
                principal.actor_type,
                &principal.actor_id,
                "worker.profile_updated",
                "Changed the sandbox of a crewmate",
                now,
            )?;
            tx.commit().map_err(map_sql_err)?;
        }
        self.get_worker(principal, worker_id)
    }

    /// Sets or clears the sandbox override of one Captain.
    pub fn set_mission_sandbox_profile(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        profile_id: Option<&SandboxProfileId>,
        changes_existing: bool,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        authorize_sandbox_assignment(&tx, principal, profile_id, changes_existing)?;
        if changes_existing && principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionCreate)?;
            principal.require_mission_access(mission_id)?;
        }
        let changed = tx
            .execute(
                "UPDATE missions SET sandbox_profile_id = ?3, sandbox_policy_json = '', updated_at = ?4 WHERE workspace_id = ?1 AND id = ?2",
                params![
                    principal.workspace_id.as_str(),
                    mission_id.as_str(),
                    profile_id.map(SandboxProfileId::as_str),
                    now.unix_secs(),
                ],
            )
            .map_err(map_sql_err)?;
        if changed == 0 {
            return Err(CaptainError::new(
                ErrorCode::NotFound,
                format!("Captain '{}' not found.", mission_id.as_str()),
                "Run `helmroom mission list` to see valid mission IDs.",
            ));
        }
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.assign.mission",
            mission_id.as_str(),
            profile_id.map_or("inherit", SandboxProfileId::as_str),
            now,
        )?;
        // why: the console reloads its Captain list on this kind
        insert_event_tx(
            &tx,
            &principal.workspace_id,
            Some(mission_id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.updated",
            "Changed the sandbox of a Captain",
            now,
        )?;
        tx.commit().map_err(map_sql_err)?;
        Ok(())
    }

    pub fn set_mission_sandbox_policy(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        policy: MissionSandboxPolicy,
    ) -> Result<Mission, CaptainError> {
        self.change_mission_policy(principal, mission_id, |_| policy)
    }

    pub fn patch_mission_sandbox_policy(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        patch: UpdateMissionSandboxPolicyRequest,
    ) -> Result<Mission, CaptainError> {
        self.change_mission_policy(principal, mission_id, |current| patch.apply(current))
    }

    fn change_mission_policy(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        change: impl FnOnce(MissionSandboxPolicy) -> MissionSandboxPolicy,
    ) -> Result<Mission, CaptainError> {
        if principal.actor_type != ActorType::System {
            principal.require_scope(Scope::MissionCreate)?;
            principal.require_mission_access(mission_id)?;
        }
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        authorize_sandbox_assignment(&tx, principal, None, true)?;
        let ws = &principal.workspace_id;
        let select = format!(
            "SELECT {} FROM missions WHERE workspace_id=?1 AND id=?2",
            crate::db::MISSION_SELECT_COLS
        );
        let read = || {
            tx.query_row(
                &select,
                params![ws.as_str(), mission_id.as_str()],
                crate::db::map_mission_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .ok_or_else(|| {
                CaptainError::new(
                    ErrorCode::NotFound,
                    "Captain not found.",
                    "Choose an existing Captain.",
                )
            })?
        };
        let mut policy = change(read()?.sandbox_policy);
        policy.validate()?;
        for id in &policy.profile_ids {
            let profile = load_profile(&tx, ws, id)?;
            if profile.kind.is_local() {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "A local profile cannot be in a sandbox pool.",
                    "Choose a remote profile or turn sandboxes off.",
                ));
            }
        }
        if policy.mode != SandboxPolicyMode::On {
            policy = MissionSandboxPolicy {
                mode: policy.mode,
                ..Default::default()
            };
        }
        let json = serde_json::to_string(&policy).map_err(|_| {
            CaptainError::new(
                ErrorCode::Internal,
                "Cannot save sandbox policy.",
                "Try again.",
            )
        })?;
        tx.execute(
            "UPDATE missions SET sandbox_profile_id=?3, sandbox_policy_json=?4, updated_at=?5 WHERE workspace_id=?1 AND id=?2",
            params![
                ws.as_str(),
                mission_id.as_str(),
                policy.profile_ids.first().map(SandboxProfileId::as_str),
                json,
                now.unix_secs()
            ],
        ).map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            ws,
            principal.actor_type,
            &principal.actor_id,
            "sandbox.policy.update",
            mission_id.as_str(),
            &json,
            now,
        )?;
        insert_event_tx(
            &tx,
            ws,
            Some(mission_id),
            None,
            principal.actor_type,
            &principal.actor_id,
            "mission.updated",
            "Changed a Captain's sandbox policy",
            now,
        )?;
        let mission = read()?;
        tx.commit().map_err(map_sql_err)?;
        Ok(mission)
    }

    /// The sandbox override a crewmate was given directly, if any.
    pub fn worker_sandbox_override(
        &self,
        workspace_id: &WorkspaceId,
        worker_id: &WorkerId,
    ) -> Result<Option<SandboxProfileId>, CaptainError> {
        let raw: Option<Option<String>> = self
            .read_conn()
            .query_row(
                "SELECT sandbox_profile_id FROM workers WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), worker_id.as_str()],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_sql_err)?;
        Ok(parse_stored_sandbox_profile_id(raw.flatten().as_deref()))
    }

    /// The profile an agent runs in: its own override, then its Captain's, then its project's.
    ///
    /// `Ok(None)` means the Helmroom host. A profile of kind `local` or a disabled one is returned
    /// as it is, so the caller decides: the first runs on the host, the second must not run at all.
    pub fn resolve_effective_sandbox_profile(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Result<Option<SandboxProfile>, CaptainError> {
        let (_, profiles) = self.sandbox_turn_pool(workspace_id, mission_id, worker_id)?;
        Ok(profiles.into_iter().next())
    }

    /// A direct worker assignment retains its own fail-closed behavior, but consumes
    /// the same mission-wide slots. An empty pool means intentional host placement.
    pub fn sandbox_turn_pool(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Result<(MissionSandboxPolicy, Vec<SandboxProfile>), CaptainError> {
        let conn = self.read_conn();
        let (json,legacy,local,worker,project)=conn.query_row(
            "SELECT m.sandbox_policy_json, m.sandbox_profile_id, s.kind='local', w.sandbox_profile_id, p.sandbox_profile_id
             FROM missions m LEFT JOIN sandbox_profiles s ON s.id=m.sandbox_profile_id
             LEFT JOIN workers w ON w.id=?3 AND w.mission_id=m.id AND w.workspace_id=m.workspace_id
             LEFT JOIN projects p ON p.id=m.project_id AND p.workspace_id=m.workspace_id
             WHERE m.workspace_id=?1 AND m.id=?2",
            params![workspace_id.as_str(),mission_id.as_str(),worker_id.map(WorkerId::as_str)],
            |r|Ok((
                r.get::<_,String>(0)?,
                r.get::<_,Option<String>>(1)?,
                r.get::<_,Option<bool>>(2)?.unwrap_or(false),
                r.get::<_,Option<String>>(3)?,
                r.get::<_,Option<String>>(4)?
            )),
        ).optional().map_err(map_sql_err)?.ok_or_else(|| CaptainError::new(
            ErrorCode::NotFound,
            "Captain not found.",
            "Choose an existing Captain."
        ))?;
        let mut policy = decode_policy(&json, legacy.as_deref(), local)?;
        let mut profiles = Vec::new();
        if let Some(raw) = worker {
            policy.fallback = Default::default();
            profiles.push(load_profile(
                &conn,
                workspace_id,
                &SandboxProfileId::parse(&raw)?,
            )?);
        } else if json.is_empty() && local {
            if let Some(raw) = legacy {
                profiles.push(load_profile(
                    &conn,
                    workspace_id,
                    &SandboxProfileId::parse(&raw)?,
                )?);
            }
        } else if policy.mode == SandboxPolicyMode::Inherit {
            if let Some(raw) = project {
                profiles.push(load_profile(
                    &conn,
                    workspace_id,
                    &SandboxProfileId::parse(&raw)?,
                )?);
            }
        } else if policy.mode == SandboxPolicyMode::On && policy.covers(worker_id.is_some()) {
            for id in &policy.profile_ids {
                match load_profile(&conn, workspace_id, id) {
                    Ok(profile) if !profile.kind.is_local() => profiles.push(profile),
                    Err(err) if err.code != ErrorCode::NotFound => return Err(err),
                    _ => {}
                }
            }
            if profiles.is_empty() {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    "No remote profiles remain in this Captain's sandbox pool.",
                    "Choose an enabled remote profile.",
                ));
            }
        }
        Ok((policy, profiles))
    }

    pub fn mission_sandbox_policy(
        &self,
        ws: &WorkspaceId,
        mid: &MissionId,
    ) -> Result<MissionSandboxPolicy, CaptainError> {
        self.get_mission(&Principal::operator(ws.clone(), "system:sandbox"), mid)
            .map(|m| m.sandbox_policy)
    }

    pub fn new_sandbox_instance_id(&self) -> Result<SandboxInstanceId, CaptainError> {
        let raw = Uuid::new_v4().simple().to_string();
        SandboxInstanceId::parse(&format!("sbi-{}", &raw[..12]))
    }

    pub fn insert_sandbox_instance(
        &self,
        new: &NewSandboxInstance,
    ) -> Result<SandboxInstance, CaptainError> {
        let id = self.new_sandbox_instance_id()?;
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO sandbox_instances (id, workspace_id, profile_id, mission_id, worker_id, provider_kind, provider_vm_id, provider_vm_name, state, preview_url, vcpu, memory_mib, disk_gib, last_active_at, created_at, updated_at, forked_from, detached) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14, ?14, ?15, ?16)",
            params![
                id.as_str(),
                new.workspace_id.as_str(),
                new.profile_id.as_str(),
                new.mission_id.as_str(),
                new.worker_id.as_ref().map(WorkerId::as_str),
                new.provider_kind.as_str(),
                new.provider_vm_id,
                new.provider_vm_name,
                new.state.as_str(),
                new.preview_url,
                new.vcpu,
                to_i64(new.memory_mib),
                to_i64(new.disk_gib),
                now,
                new.forked_from.as_ref().map(SandboxInstanceId::as_str),
                i64::from(new.detached),
            ],
        )
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Conflict,
                format!("Could not record the new sandbox: {err}"),
                "Another turn may have started a sandbox for the same agent; retry.",
            )
        })?;
        let instance = load_instance(&conn, &new.workspace_id, &id)?;
        drop(conn);
        self.sandbox_instance_event(
            &instance,
            "sandbox.instance.created",
            &format!(
                "Started {} sandbox {}",
                instance.provider_kind.display_name(),
                instance.provider_vm_name
            ),
        );
        Ok(instance)
    }

    /// The VM that already serves this owner under this profile, if there is one.
    pub fn find_sandbox_instance(
        &self,
        workspace_id: &WorkspaceId,
        profile_id: &SandboxProfileId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Result<Option<SandboxInstance>, CaptainError> {
        self.read_conn()
            .query_row(
                &format!(
                    "SELECT {INSTANCE_SELECT_COLS} FROM sandbox_instances WHERE workspace_id = ?1 AND profile_id = ?2 AND mission_id = ?3 AND COALESCE(worker_id, '') = ?4 AND detached = 0"
                ),
                params![
                    workspace_id.as_str(),
                    profile_id.as_str(),
                    mission_id.as_str(),
                    worker_id.map_or("", WorkerId::as_str),
                ],
                map_instance_row,
            )
            .optional()
            .map_err(map_sql_err)?
            .transpose()
    }

    pub fn get_sandbox_instance(
        &self,
        workspace_id: &WorkspaceId,
        id: &SandboxInstanceId,
    ) -> Result<SandboxInstance, CaptainError> {
        load_instance(&self.read_conn(), workspace_id, id)
    }

    /// Lists sandboxes, optionally only those of one Captain or one crewmate.
    pub fn list_sandbox_instances(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: Option<&MissionId>,
        worker_id: Option<&WorkerId>,
    ) -> Result<Vec<SandboxInstance>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {INSTANCE_SELECT_COLS} FROM sandbox_instances WHERE workspace_id = ?1 AND (?2 IS NULL OR mission_id = ?2) AND (?3 IS NULL OR worker_id = ?3) ORDER BY created_at ASC, rowid ASC LIMIT 1000"
            ))
            .map_err(map_sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    workspace_id.as_str(),
                    mission_id.map(MissionId::as_str),
                    worker_id.map(WorkerId::as_str),
                ],
                map_instance_row,
            )
            .map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    /// Slot accounting must not use the display list's 1000-row limit. An
    /// unconfirmed destroy can still leave a billable VM at the provider.
    pub fn occupied_sandbox_slots(
        &self,
        ws: &WorkspaceId,
        mid: &MissionId,
    ) -> Result<Vec<SandboxInstance>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt=conn.prepare(&format!("SELECT {INSTANCE_SELECT_COLS} FROM sandbox_instances WHERE workspace_id=?1 AND mission_id=?2 AND (state IN ('starting','running','destroying') OR (state='failed' AND last_error LIKE 'destroy failed:%'))")).map_err(map_sql_err)?;
        stmt.query_map(params![ws.as_str(), mid.as_str()], map_instance_row)
            .map_err(map_sql_err)?
            .map(|row| row.map_err(map_sql_err)?)
            .collect()
    }

    /// Every sandbox in every workspace, for the daemon's own cleanup.
    pub fn list_all_sandbox_instances_internal(
        &self,
    ) -> Result<Vec<SandboxInstance>, CaptainError> {
        let conn = self.read_conn();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {INSTANCE_SELECT_COLS} FROM sandbox_instances ORDER BY created_at ASC, rowid ASC"
            ))
            .map_err(map_sql_err)?;
        let rows = stmt.query_map([], map_instance_row).map_err(map_sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(map_sql_err)??);
        }
        Ok(out)
    }

    pub fn update_sandbox_instance(
        &self,
        workspace_id: &WorkspaceId,
        id: &SandboxInstanceId,
        update: &SandboxInstanceUpdate,
    ) -> Result<SandboxInstance, CaptainError> {
        let now = self.clock.now().unix_secs();
        let conn = self.conn.lock();
        let current = load_instance(&conn, workspace_id, id)?;
        let state = update.state.unwrap_or(current.state);
        let state_changed = state != current.state;
        let provider_vm_id = update
            .provider_vm_id
            .clone()
            .unwrap_or(current.provider_vm_id);
        let provider_vm_name = update
            .provider_vm_name
            .clone()
            .unwrap_or(current.provider_vm_name);
        let preview_url = update.preview_url.clone().unwrap_or(current.preview_url);
        let last_error = update
            .last_error
            .clone()
            .unwrap_or(current.last_error)
            .map(|err| err.chars().take(512).collect::<String>());
        let last_active_at = if update.touch_activity {
            Some(now)
        } else {
            current.last_active_at.map(Timestamp::unix_secs)
        };
        conn.execute(
            "UPDATE sandbox_instances SET state = ?3, provider_vm_id = ?4, provider_vm_name = ?5, preview_url = ?6, vcpu = ?7, memory_mib = ?8, disk_gib = ?9, last_error = ?10, last_active_at = ?11, updated_at = ?12 WHERE workspace_id = ?1 AND id = ?2",
            params![
                workspace_id.as_str(),
                id.as_str(),
                state.as_str(),
                provider_vm_id,
                provider_vm_name,
                preview_url,
                update.vcpu.or(current.vcpu),
                to_i64(update.memory_mib.or(current.memory_mib)),
                to_i64(update.disk_gib.or(current.disk_gib)),
                last_error,
                last_active_at,
                now,
            ],
        )
        .map_err(map_sql_err)?;
        let instance = load_instance(&conn, workspace_id, id)?;
        drop(conn);
        if state_changed {
            self.sandbox_instance_event(
                &instance,
                "sandbox.instance.updated",
                &format!(
                    "Sandbox {} is {}",
                    instance.provider_vm_name,
                    instance.state.as_str()
                ),
            );
        }
        Ok(instance)
    }

    /// Forgets a sandbox whose VM is gone. Returns whether a row was removed.
    pub fn delete_sandbox_instance(
        &self,
        workspace_id: &WorkspaceId,
        id: &SandboxInstanceId,
    ) -> Result<bool, CaptainError> {
        let conn = self.conn.lock();
        let Ok(instance) = load_instance(&conn, workspace_id, id) else {
            return Ok(false);
        };
        let removed = conn
            .execute(
                "DELETE FROM sandbox_instances WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id.as_str(), id.as_str()],
            )
            .map_err(map_sql_err)?;
        drop(conn);
        if removed > 0 {
            self.sandbox_instance_event(
                &instance,
                "sandbox.instance.destroyed",
                &format!("Destroyed sandbox {}", instance.provider_vm_name),
            );
        }
        Ok(removed > 0)
    }

    // why: the console shows sandboxes live, so every change of one is announced like any other change
    fn sandbox_instance_event(&self, instance: &SandboxInstance, kind: &str, summary: &str) {
        let _ = self.append_event(
            &instance.workspace_id,
            Some(&instance.mission_id),
            instance.worker_id.as_ref(),
            ActorType::System,
            "system:sandbox",
            kind,
            summary,
        );
    }

    /// Checks, without changing anything, that `principal` may put something into `profile_id`.
    // why: a Captain or crewmate is created before its sandbox is recorded, so a refused profile has to be caught before the create
    pub fn check_sandbox_assignment(
        &self,
        principal: &Principal,
        profile_id: Option<&SandboxProfileId>,
        changes_existing: bool,
    ) -> Result<(), CaptainError> {
        let conn = self.read_conn();
        authorize_sandbox_assignment(&conn, principal, profile_id, changes_existing)
    }

    /// Writes one line to the audit log for something done to a sandbox.
    pub fn audit_sandbox_action(
        &self,
        principal: &Principal,
        action: &str,
        target_id: &str,
        summary: &str,
    ) -> Result<(), CaptainError> {
        let now = self.clock.now();
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sql_err)?;
        insert_audit_tx(
            &tx,
            &principal.workspace_id,
            principal.actor_type,
            &principal.actor_id,
            action,
            target_id,
            summary,
            now,
        )?;
        tx.commit().map_err(map_sql_err)
    }
}

/// A folder on the host that files coming out of a sandbox are written into. Nothing a guest names can land outside it.
// why: file names reported by a VM are untrusted; every path is checked and then resolved from the open folder handle, refusing links, so neither `..` nor a planted symlink leads out
#[derive(Debug)]
pub struct SandboxArtifactDir {
    dir: ScopedDir,
}

fn artifact_err(rel: &str, err: &ScopedFsError) -> CaptainError {
    if err.is_refusal() {
        CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Refused a sandbox file path that leaves the workspace: {rel}"),
            "Files from a sandbox are only written inside the shared workspace, never through a link.",
        )
    } else if matches!(err, ScopedFsError::NotFound) {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("No such workspace file: {rel}"),
            "",
        )
    } else {
        CaptainError::new(
            ErrorCode::Internal,
            format!("Could not access workspace file {rel}: {err}"),
            "Check the permissions and free space of the shared workspace.",
        )
    }
}

impl SandboxArtifactDir {
    /// Opens the folder, creating it when it is missing.
    pub fn open(root: &Path) -> Result<Self, CaptainError> {
        ScopedDir::create(root)
            .map(|dir| Self { dir })
            .map_err(|err| artifact_err("", &err))
    }

    /// Writes a file below the folder, creating the folders above it. A link anywhere on the path is refused.
    pub fn write(&self, rel: &str, bytes: &[u8], executable: bool) -> Result<(), CaptainError> {
        let rel = validate_synced_rel_path(rel)?;
        let mode = if executable { 0o755 } else { 0o644 };
        self.dir
            .write_strict(rel, bytes, false, Some(mode))
            .map_err(|err| artifact_err(rel, &err))
    }

    /// Reads a file below the folder, refusing links and anything larger than `max_bytes`.
    pub fn read(&self, rel: &str, max_bytes: u64) -> Result<Vec<u8>, CaptainError> {
        let rel = validate_synced_rel_path(rel)?;
        let file = self
            .dir
            .open_regular_strict(rel)
            .map_err(|err| artifact_err(rel, &err))?;
        if file.len > max_bytes {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Workspace file {rel} is larger than {max_bytes} bytes."),
                "Large files are not copied between the host and a sandbox.",
            ));
        }
        file.read_prefix(max_bytes)
            .map_err(|err| artifact_err(rel, &ScopedFsError::Io(err)))
    }

    /// Size, modification time and executable bit of a regular file, or `None` when there is none at the path.
    #[must_use]
    pub fn stat(&self, rel: &str) -> Option<(u64, i64, bool)> {
        let rel = validate_synced_rel_path(rel).ok()?;
        let file = self.dir.open_regular_strict(rel).ok()?;
        Some((file.len, file.mtime_secs(), file.executable))
    }

    /// Removes a regular file below the folder. Returns false when there was none.
    pub fn remove(&self, rel: &str) -> Result<bool, CaptainError> {
        let rel = validate_synced_rel_path(rel)?;
        match self.dir.remove_file_strict(rel) {
            Ok(()) => Ok(true),
            Err(ScopedFsError::NotFound) => Ok(false),
            Err(err) => Err(artifact_err(rel, &err)),
        }
    }
}
