//! Owns sandbox profiles and the VMs started from them: who may change what, when a VM is created, woken, forked or destroyed.

mod policy;
pub use policy::TurnPlacement;
use policy::{MissionSlots, Reservation, StartError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use helmroom_core::sandbox::{
    CreateSandboxProfileRequest, DestroySandboxResponse, ProbeSandboxPreviewRequest,
    SANDBOX_SECRET_MAX_BYTES, SandboxCapabilities, SandboxDetectResponse,
    SandboxExposedPortResponse, SandboxInstance, SandboxInstanceId, SandboxKind,
    SandboxProbePreviewResponse, SandboxProbeResponse, SandboxProfile, SandboxProfileId,
    SandboxSnapshotResponse, SandboxState, SandboxTopology, UpdateSandboxProfileRequest,
    validate_sandbox_auth_env_var, validate_sandbox_cli_command, validate_sandbox_extra_config,
    validate_sandbox_profile_fields, validate_sandbox_vm_ref,
};
use helmroom_core::skills::AttachedSkillRef;
use helmroom_core::types::{MissionId, WorkerId, WorkspaceId};
use helmroom_core::{ActorType, CaptainError, ErrorCode, Principal};
use helmroom_store::{
    CaptainStore, NewSandboxInstance, SandboxInstanceUpdate, SandboxSecretChange,
    VerifiedSandboxProbe, require_sandbox_admin,
};
use parking_lot::{Mutex, RwLock};
use tokio::sync::Mutex as AsyncMutex;

use super::detect::{HostEnvLookup, detect_providers, process_env, usable_env_value};
use super::http_util::{ProviderFailure, provider_failure};
use super::secrets::SecretSealer;
use super::sync::{SyncLimits, SyncReport, SyncState, SyncTarget, pull_tree, push_tree};
use super::{
    CancelToken, CreateSpec, DriverContext, ExecSpec, ProbeReport, SandboxDriver, VmInfo,
    exec_collect, sh_quote, unsupported,
};

/// How long a new or woken VM may take to report that it runs.
const BOOT_TIMEOUT: Duration = Duration::from_secs(240);
const PROBE_TIMEOUT: Duration = Duration::from_secs(45);
/// What a probe of a `local` profile says.
const LOCAL_PROBE_DETAIL: &str = "Runs on the Helmroom host, so there is nothing to reach.";
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(90);

/// What getting a VM ready for a turn is doing, reported as it moves on so the room can say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStage {
    Waiting(usize, u32),
    /// The VM is being found, woken or created.
    StartingVm(SandboxKind),
    /// The VM runs; the workspace and the attached skills are being copied into it.
    CopyingWorkspace,
}

/// Everything a turn needs to run inside its VM.
#[derive(Debug, Clone)]
pub struct SandboxTurn {
    pub profile: SandboxProfile,
    pub instance: SandboxInstance,
    pub driver: Arc<dyn SandboxDriver>,
    pub ctx: Arc<DriverContext>,
    pub host_workspace_dir: PathBuf,
    pub host_skills_dir: PathBuf,
    pub guest_workspace_dir: String,
    pub guest_state_dir: String,
    pub guest_skills_dir: String,
    /// What was copied into the VM before the turn.
    pub pushed: SyncReport,
}

impl SandboxTurn {
    #[must_use]
    pub fn target(&self) -> SyncTarget {
        SyncTarget {
            driver: Arc::clone(&self.driver),
            ctx: Arc::clone(&self.ctx),
            vm_id: self.instance.provider_vm_id.clone(),
        }
    }

    /// The folder in the guest that is put in front of `PATH`, for a `helmroom` CLI placed there.
    #[must_use]
    pub fn guest_bin_dir(&self) -> String {
        format!("{}/bin", self.guest_state_dir)
    }
}

/// The registry of drivers and the lifecycle of every sandbox VM.
pub struct SandboxManager {
    store: Arc<CaptainStore>,
    sealer: SecretSealer,
    drivers: RwLock<HashMap<SandboxKind, Arc<dyn SandboxDriver>>>,
    /// False until the first profile exists, so a daemon without sandboxes pays one atomic load per turn.
    any_profile: AtomicBool,
    slots: Mutex<HashMap<MissionId, Arc<MissionSlots>>>,
    owner_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    sync_states: Mutex<HashMap<String, Arc<AsyncMutex<SyncState>>>>,
    limits: SyncLimits,
    /// How the daemon's own environment is read: for a credential variable, and for `PATH` when the host is scanned.
    host_env: RwLock<HostEnvLookup>,
}

impl std::fmt::Debug for SandboxManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxManager")
            .field("drivers", &self.drivers.read().len())
            .field("any_profile", &self.any_profile.load(Ordering::Relaxed))
            .finish()
    }
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn forbidden(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::Forbidden, message, hint)
}

fn random_hex(bytes: usize) -> Result<String, CaptainError> {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    Ok(hex::encode(raw))
}

fn short_id(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let start = clean.len().saturating_sub(8);
    clean[start..].to_string()
}

/// A VM name every provider accepts: lower-case letters, digits and hyphens, starting with a letter.
fn vm_name(mission_id: &MissionId, owner: Option<&WorkerId>) -> Result<String, CaptainError> {
    Ok(format!(
        "hr-{}-{}-{}",
        short_id(mission_id.as_str()),
        owner.map_or_else(|| "cap".to_string(), |w| short_id(w.as_str())),
        random_hex(3)?
    ))
}

fn extra_flag(profile: &SandboxProfile, key: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(&profile.extra_config_json)
        .ok()
        .and_then(|value| value.get(key).and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// A credential as it was typed, trimmed and checked. `None` when nothing was typed.
fn checked_secret(raw: &str) -> Result<Option<&str>, CaptainError> {
    let secret = raw.trim();
    if secret.is_empty() {
        return Ok(None);
    }
    if secret.len() > SANDBOX_SECRET_MAX_BYTES || secret.chars().any(char::is_control) {
        return Err(invalid(
            "The sandbox credential is too long or holds control characters.",
            "Paste the provider token or API key on one line.",
        ));
    }
    Ok(Some(secret))
}

/// What to try when a provider did not accept a profile that was about to be saved.
// why: the advice follows what went wrong, so an outage or a dead address never sends someone off to make a new key
fn unverified_profile_hint(kind: SandboxKind, failure: ProviderFailure) -> String {
    let provider = kind.display_name();
    match failure {
        ProviderFailure::Outage => {
            return format!(
                "Nothing was saved. {provider} is having trouble on its side, so wait a moment and try again. Your credential may be fine."
            );
        }
        ProviderFailure::Unreachable | ProviderFailure::TimedOut if !kind.uses_cli() => {
            return format!(
                "Nothing was saved. Check the API address and that the Helmroom host can reach {provider}, then try again."
            );
        }
        _ => {}
    }
    match kind {
        SandboxKind::Boat => {
            "Nothing was saved. Check the API key (`boat api-key create helmroom` makes one) and the API address, then try again."
        }
        SandboxKind::Boxd => {
            // why: a token replaces the sign-in, never the program, so installing comes first and the token is not offered in its place
            "Nothing was saved. Helmroom runs the `boxd` CLI on its host, so install it there first. Then run `boxd auth login`, or enter a token, and try again."
        }
        SandboxKind::E2b => {
            "Nothing was saved. Check the API key from the E2B dashboard and the API address, then try again."
        }
        SandboxKind::Daytona => {
            "Nothing was saved. Check the API key and, for a self-hosted Daytona, its API address, then try again."
        }
        SandboxKind::FlySprites => {
            "Nothing was saved. Check the Sprites token and the API address, then try again."
        }
        SandboxKind::Rackbay => {
            "Nothing was saved. Check the rack address and its token, and that the Helmroom host can reach the rack, then try again."
        }
        SandboxKind::CustomCli => {
            "Nothing was saved. Check that the driver program is on the daemon's PATH and answers `probe`, then try again."
        }
        SandboxKind::Local => "Nothing was saved. Try again.",
    }
    .to_string()
}

impl SandboxManager {
    /// Builds a manager with every built-in driver, keeping the credential key in `data_dir`.
    #[must_use]
    pub fn new(store: Arc<CaptainStore>, data_dir: &Path) -> Self {
        Self::with_sealer(store, SecretSealer::in_dir(data_dir))
    }

    #[must_use]
    pub fn with_sealer(store: Arc<CaptainStore>, sealer: SecretSealer) -> Self {
        let any_profile = store.has_any_sandbox_profile();
        let manager = Self {
            store,
            sealer,
            drivers: RwLock::new(HashMap::new()),
            any_profile: AtomicBool::new(any_profile),
            slots: Mutex::default(),
            owner_locks: Mutex::new(HashMap::new()),
            sync_states: Mutex::new(HashMap::new()),
            limits: SyncLimits::default(),
            host_env: RwLock::new(process_env()),
        };
        manager.register_driver(Arc::new(super::rackbay::RackbayDriver::new()));
        manager.register_driver(Arc::new(super::boxd::BoxdDriver::new()));
        manager.register_driver(Arc::new(super::boat::BoatDriver::new()));
        manager.register_driver(Arc::new(super::e2b::E2bDriver::new()));
        manager.register_driver(Arc::new(super::daytona::DaytonaDriver::new()));
        manager.register_driver(Arc::new(super::sprites::SpritesDriver::new()));
        manager.register_driver(Arc::new(super::custom_cli::CustomCliDriver::new()));
        manager
    }

    /// Adds a driver, replacing the one registered for the same kind.
    pub fn register_driver(&self, driver: Arc<dyn SandboxDriver>) {
        self.drivers.write().insert(driver.kind(), driver);
    }

    /// The driver for a kind of sandbox.
    pub fn driver(&self, kind: SandboxKind) -> Result<Arc<dyn SandboxDriver>, CaptainError> {
        self.drivers.read().get(&kind).cloned().ok_or_else(|| {
            CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!(
                    "No driver is installed for {} sandboxes.",
                    kind.display_name()
                ),
                "Pick another sandbox profile.",
            )
        })
    }

    /// Replaces how the daemon's environment is read.
    // why: a test cannot change the real environment while other threads read it, so it hands in the variables and the PATH it wants seen
    pub fn set_host_env_lookup(&self, lookup: HostEnvLookup) {
        *self.host_env.write() = lookup;
    }

    fn host_env(&self) -> HostEnvLookup {
        Arc::clone(&self.host_env.read())
    }

    /// The credential the daemon was started with under `name`, when it holds one.
    fn env_credential(&self, name: &str) -> Option<String> {
        usable_env_value(&self.host_env(), name)
    }

    /// True once any sandbox profile exists. Turns skip all sandbox work while it is false.
    #[must_use]
    pub fn has_profiles(&self) -> bool {
        self.any_profile.load(Ordering::Relaxed)
    }

    fn context(&self, profile: &SandboxProfile) -> Result<DriverContext, CaptainError> {
        let sealed = self
            .store
            .sandbox_profile_sealed_secret_internal(&profile.workspace_id, &profile.id)?;
        let secret = match sealed {
            Some(sealed) => Some(self.sealer.open(&profile.id, &sealed)?.to_string()),
            // why: a profile without a stored credential uses the variable the daemon was started with, so a secret can stay out of the database altogether
            None => self.env_credential(profile.effective_auth_env_var()),
        };
        Ok(DriverContext::new(profile.clone(), secret))
    }

    fn seal_new_secret(
        &self,
        id: &SandboxProfileId,
        raw: &str,
    ) -> Result<Option<Vec<u8>>, CaptainError> {
        match checked_secret(raw)? {
            Some(secret) => self.sealer.seal(id, secret.as_bytes()).map(Some),
            None => Ok(None),
        }
    }

    /// Lists the workspace's profiles. Credentials are never part of a profile.
    pub fn list_profiles(
        &self,
        principal: &Principal,
    ) -> Result<Vec<SandboxProfile>, CaptainError> {
        require_sandbox_admin(principal)?;
        self.store.list_sandbox_profiles(&principal.workspace_id)
    }

    pub fn get_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
    ) -> Result<SandboxProfile, CaptainError> {
        require_sandbox_admin(principal)?;
        self.store.get_sandbox_profile(&principal.workspace_id, id)
    }

    /// Saves a new profile.
    ///
    /// With `verify_on_create` the provider is reached first, with exactly what would be saved. Nothing is
    /// saved unless it answered, and its answer is stored on the new profile in the same write.
    // why: the database work runs inline, so the HTTP layer calls this from the blocking pool
    pub async fn create_profile(
        &self,
        principal: &Principal,
        req: &CreateSandboxProfileRequest,
    ) -> Result<SandboxProfile, CaptainError> {
        require_sandbox_admin(principal)?;
        let id = self.store.new_sandbox_profile_id()?;
        // why: a local profile has no provider to reach, so there is nothing to verify
        if !req.verify_on_create || req.kind.is_local() {
            let sealed = self.seal_new_secret(&id, &req.secret_value)?;
            let profile =
                self.store
                    .create_sandbox_profile(principal, &id, req, sealed.as_deref())?;
            self.any_profile.store(true, Ordering::Relaxed);
            return Ok(profile);
        }
        // why: every reason to refuse the profile is found before its provider hears of it
        let typed = checked_secret(&req.secret_value)?;
        let candidate = self.store.check_new_sandbox_profile(principal, &id, req)?;
        let secret = typed
            .map(str::to_string)
            .or_else(|| self.env_credential(candidate.effective_auth_env_var()));
        let ctx = DriverContext::new(candidate, secret);
        let report = self.probe_with(&ctx).await;
        let detail: String = report.detail.chars().take(500).collect();
        if !report.ok {
            let hint = unverified_profile_hint(req.kind, provider_failure(&detail));
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                detail,
                hint,
            ));
        }
        // why: the credential is sealed only now, so a profile that is refused leaves no key file and no ciphertext behind
        let sealed = self.seal_new_secret(&id, &req.secret_value)?;
        let profile = self.store.create_verified_sandbox_profile(
            principal,
            &id,
            req,
            sealed.as_deref(),
            VerifiedSandboxProbe {
                detail: &detail,
                capabilities: report.capabilities,
            },
        )?;
        self.any_profile.store(true, Ordering::Relaxed);
        Ok(profile)
    }

    pub fn update_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
        req: &UpdateSandboxProfileRequest,
    ) -> Result<SandboxProfile, CaptainError> {
        require_sandbox_admin(principal)?;
        let sealed = match req.secret_value.as_deref() {
            Some(raw) => self.seal_new_secret(id, raw)?,
            None => None,
        };
        let change = match (&req.secret_value, sealed.as_deref()) {
            (None, _) => SandboxSecretChange::Keep,
            (Some(_), None) => SandboxSecretChange::Clear,
            (Some(_), Some(sealed)) => SandboxSecretChange::Set(sealed),
        };
        self.store
            .update_sandbox_profile(principal, id, req, change)
    }

    pub fn delete_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
    ) -> Result<(), CaptainError> {
        require_sandbox_admin(principal)?;
        self.store.delete_sandbox_profile(principal, id)?;
        self.any_profile
            .store(self.store.has_any_sandbox_profile(), Ordering::Relaxed);
        Ok(())
    }

    /// Asks the provider behind `ctx` whether it answers. What comes back no longer holds the credential.
    async fn probe_with(&self, ctx: &DriverContext) -> ProbeReport {
        let driver = match self.driver(ctx.profile.kind) {
            Ok(driver) => driver,
            Err(err) => return ProbeReport::failed(err.message),
        };
        let outcome = tokio::time::timeout(PROBE_TIMEOUT, driver.probe(ctx)).await;
        let mut report = match outcome {
            Ok(Ok(report)) => report,
            Ok(Err(err)) => ProbeReport::failed(err.message),
            Err(_) => ProbeReport::failed(format!(
                "{} did not respond in time.\nNo answer within {} seconds.",
                ctx.profile.kind.display_name(),
                PROBE_TIMEOUT.as_secs()
            )),
        };
        report.detail = ctx.redact(&report.detail);
        report.version = report.version.map(|v| ctx.redact(&v));
        report
    }

    /// What the Helmroom host already has for each sandbox provider: a credential variable, the provider's program, custom drivers.
    ///
    /// It only looks. No program is started, no network is used and no variable's value is returned.
    pub async fn detect(
        &self,
        principal: &Principal,
    ) -> Result<SandboxDetectResponse, CaptainError> {
        require_sandbox_admin(principal)?;
        let env = self.host_env();
        // why: reading every PATH folder is disk work, which must not hold an async worker
        tokio::task::spawn_blocking(move || detect_providers(&env))
            .await
            .map_err(|err| {
                CaptainError::new(
                    ErrorCode::Internal,
                    format!("The host scan did not finish: {err}"),
                    "Try again.",
                )
            })
    }

    /// Reaches a provider with settings that are not saved, and reports what it answered. Nothing is stored.
    ///
    /// The credential is the one in the request, else the one stored on `existing_profile_id` unless
    /// `clear_secret` is set, else the daemon's own environment variable.
    pub async fn probe_preview(
        &self,
        principal: &Principal,
        req: &ProbeSandboxPreviewRequest,
    ) -> Result<SandboxProbePreviewResponse, CaptainError> {
        require_sandbox_admin(principal)?;
        let typed = checked_secret(&req.secret_value)?;
        let auth_env_var = validate_sandbox_auth_env_var(&req.auth_env_var)?;
        let cli_command = validate_sandbox_cli_command(req.kind, &req.cli_command)?;
        let extra_config_json = validate_sandbox_extra_config(&req.extra_config_json)?;
        validate_sandbox_profile_fields(
            req.kind,
            &req.endpoint_url,
            "",
            "",
            None,
            None,
            None,
            None,
            None,
        )?;
        let existing = match &req.existing_profile_id {
            Some(id) => {
                let existing = self
                    .store
                    .get_sandbox_profile(&principal.workspace_id, id)?;
                // why: a stored credential is only ever sent to the kind of provider it was stored for
                if existing.kind != req.kind {
                    return Err(invalid(
                        format!(
                            "Sandbox profile \"{}\" is a {} profile, so it cannot be tested as {}.",
                            existing.name,
                            existing.kind.as_str(),
                            req.kind.as_str()
                        ),
                        "A profile keeps its kind. Test it with its own kind, or leave existing_profile_id out.",
                    ));
                }
                Some(existing)
            }
            None => None,
        };
        let stored_secret = match (&existing, typed) {
            (Some(existing), None) if !req.clear_secret => {
                match self
                    .store
                    .sandbox_profile_sealed_secret_internal(&existing.workspace_id, &existing.id)?
                {
                    Some(sealed) => Some(self.sealer.open(&existing.id, &sealed)?.to_string()),
                    None => None,
                }
            }
            _ => None,
        };
        let base = match existing {
            Some(existing) => existing,
            None => {
                let now = self.store.now();
                SandboxProfile {
                    id: self.store.new_sandbox_profile_id()?,
                    workspace_id: principal.workspace_id.clone(),
                    name: req.kind.display_name().to_string(),
                    kind: req.kind,
                    has_secret: false,
                    endpoint_url: String::new(),
                    auth_env_var: String::new(),
                    cli_command: String::new(),
                    default_image: String::new(),
                    default_vcpu: None,
                    default_memory_mib: None,
                    default_disk_gib: None,
                    idle_pause_secs: None,
                    ttl_secs: None,
                    topology: SandboxTopology::default(),
                    network_isolated: false,
                    callback_url: String::new(),
                    extra_config_json: String::new(),
                    enabled: true,
                    is_default: false,
                    capabilities: SandboxCapabilities::for_kind(req.kind),
                    last_probe_ok: None,
                    last_probe_detail: String::new(),
                    last_probed_at: None,
                    created_at: now,
                    updated_at: now,
                }
            }
        };
        // why: the settings under test replace the saved ones, so an edit is checked as it would be stored
        let profile = SandboxProfile {
            endpoint_url: req.endpoint_url.trim().to_string(),
            auth_env_var,
            cli_command,
            extra_config_json,
            ..base
        };
        let known_capabilities = profile.capabilities;
        let report = if req.kind.is_local() {
            ProbeReport::ok(LOCAL_PROBE_DETAIL)
        } else {
            let secret = typed
                .map(str::to_string)
                .or(stored_secret)
                .or_else(|| self.env_credential(profile.effective_auth_env_var()));
            let ctx = DriverContext::new(profile, secret);
            self.probe_with(&ctx).await
        };
        // why: only a custom driver reports its own abilities; every built-in kind keeps its fixed matrix
        let reported = report
            .capabilities
            .filter(|_| req.kind == SandboxKind::CustomCli);
        Ok(SandboxProbePreviewResponse {
            kind: req.kind,
            ok: report.ok,
            detail: report.detail.chars().take(500).collect(),
            version: report.version.map(|v| v.chars().take(80).collect()),
            capabilities: reported.unwrap_or(known_capabilities),
        })
    }

    /// Checks that a profile reaches its provider and stores the answer on the profile.
    pub async fn probe_profile(
        &self,
        principal: &Principal,
        id: &SandboxProfileId,
    ) -> Result<SandboxProbeResponse, CaptainError> {
        require_sandbox_admin(principal)?;
        let profile = self
            .store
            .get_sandbox_profile(&principal.workspace_id, id)?;
        let report = if profile.kind.is_local() {
            ProbeReport::ok(LOCAL_PROBE_DETAIL)
        } else {
            match self.context(&profile) {
                Ok(ctx) => self.probe_with(&ctx).await,
                Err(err) => ProbeReport::failed(err.message),
            }
        };
        let detail: String = report.detail.chars().take(500).collect();
        // why: only a custom driver reports its own abilities; every built-in kind keeps its fixed matrix
        let reported = report
            .capabilities
            .filter(|_| profile.kind == SandboxKind::CustomCli);
        let stored = self.store.record_sandbox_probe(
            &principal.workspace_id,
            id,
            report.ok,
            &detail,
            reported,
        )?;
        let _ = self.store.audit_sandbox_action(
            principal,
            "sandbox.profile.probe",
            id.as_str(),
            if report.ok {
                "Probe succeeded"
            } else {
                "Probe failed"
            },
        );
        Ok(SandboxProbeResponse {
            profile_id: id.clone(),
            kind: profile.kind,
            ok: report.ok,
            detail,
            version: report.version.map(|v| v.chars().take(80).collect()),
            capabilities: stored.capabilities,
            probed_at: stored.last_probed_at.unwrap_or_else(|| self.store.now()),
        })
    }

    /// The profile a turn must run in, or `None` for the Helmroom host.
    ///
    /// A disabled profile is an error: an agent that was put in a sandbox is never moved to the host silently.
    pub fn resolve_for_turn(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Result<Option<SandboxProfile>, CaptainError> {
        if !self.has_profiles() {
            return Ok(None);
        }
        let (_, pool) = self.enabled_pool(workspace_id, mission_id, worker_id)?;
        Ok(pool.into_iter().next())
    }

    pub(crate) fn record_host_fallback(
        &self,
        profile: &SandboxProfile,
        mission: &MissionId,
        worker: Option<&WorkerId>,
        notice: &str,
    ) -> Result<(), CaptainError> {
        self.store.append_chat_reply(
            &profile.workspace_id,
            mission,
            worker,
            "Sandbox",
            "system",
            notice,
        )?;
        Ok(())
    }

    fn owner_lock(&self, key: String) -> Arc<AsyncMutex<()>> {
        Arc::clone(self.owner_locks.lock().entry(key).or_default())
    }

    fn sync_state(&self, instance: &SandboxInstanceId, tree: &str) -> Arc<AsyncMutex<SyncState>> {
        Arc::clone(
            self.sync_states
                .lock()
                .entry(format!("{}/{tree}", instance.as_str()))
                .or_default(),
        )
    }

    fn forget_sync_state(&self, instance: &SandboxInstanceId) {
        let prefix = format!("{}/", instance.as_str());
        self.sync_states
            .lock()
            .retain(|key, _| !key.starts_with(&prefix));
    }

    fn create_spec(
        profile: &SandboxProfile,
        mission_id: &MissionId,
        owner: Option<&WorkerId>,
        name: Option<String>,
    ) -> Result<CreateSpec, CaptainError> {
        let mut labels = vec![
            (
                "helmroom-mission".to_string(),
                mission_id.as_str().to_string(),
            ),
            (
                "helmroom-profile".to_string(),
                profile.id.as_str().to_string(),
            ),
        ];
        if let Some(worker) = owner {
            labels.push(("helmroom-crewmate".to_string(), worker.as_str().to_string()));
        }
        Ok(CreateSpec {
            name: match name {
                Some(name) => name,
                None => vm_name(mission_id, owner)?,
            },
            image: Some(profile.default_image.trim().to_string()).filter(|i| !i.is_empty()),
            vcpu: profile.default_vcpu,
            memory_mib: profile.default_memory_mib,
            disk_gib: profile.default_disk_gib,
            idle_pause_secs: profile.idle_pause_secs,
            ttl_secs: profile.ttl_secs,
            network_isolated: profile.network_isolated,
            labels,
        })
    }

    /// Waits until a VM reports that it runs. Fails when it ends up failed, gone or still not running in time.
    async fn wait_running(
        driver: &dyn SandboxDriver,
        ctx: &DriverContext,
        mut info: VmInfo,
    ) -> Result<VmInfo, CaptainError> {
        let started = Instant::now();
        let mut pause = Duration::from_millis(400);
        loop {
            match info.state {
                SandboxState::Running => return Ok(info),
                SandboxState::Failed | SandboxState::Destroyed | SandboxState::Destroying => {
                    return Err(CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!(
                            "The {} sandbox did not start (state: {}).",
                            ctx.profile.kind.display_name(),
                            info.state.as_str()
                        ),
                        "Check the provider's console, then destroy the sandbox so a fresh one is started.",
                    ));
                }
                _ => {}
            }
            if started.elapsed() >= BOOT_TIMEOUT {
                return Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    format!(
                        "The {} sandbox was not running after {} seconds (state: {}).",
                        ctx.profile.kind.display_name(),
                        BOOT_TIMEOUT.as_secs(),
                        info.state.as_str()
                    ),
                    "Try again; if it keeps happening, check the provider's status.",
                ));
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(3));
            let preview = info.preview_url.take();
            info = driver.inspect(ctx, &info.vm_id).await?;
            if info.preview_url.is_none() {
                info.preview_url = preview;
            }
        }
    }

    fn info_update(current: &SandboxInstance, info: &VmInfo, touch: bool) -> SandboxInstanceUpdate {
        // why: only a copy is ever named by a person, and that name stays whatever the provider calls the VM; a name equal to the VM id was a stand-in for a reply that carried none
        let keeps_name = current.forked_from.is_some()
            && !current.provider_vm_name.is_empty()
            && current.provider_vm_name != current.provider_vm_id;
        SandboxInstanceUpdate {
            state: Some(info.state),
            provider_vm_name: Some(info.name.clone())
                .filter(|name| !name.is_empty() && !keeps_name),
            preview_url: info.preview_url.clone().map(Some),
            vcpu: info.vcpu,
            memory_mib: info.memory_mib,
            disk_gib: info.disk_gib,
            last_error: Some(None),
            touch_activity: touch,
            ..SandboxInstanceUpdate::default()
        }
    }

    fn record_failure(&self, instance: &SandboxInstance, err: &CaptainError) {
        let _ = self.store.update_sandbox_instance(
            &instance.workspace_id,
            &instance.id,
            &SandboxInstanceUpdate {
                last_error: Some(Some(err.message.clone())),
                ..SandboxInstanceUpdate::default()
            },
        );
    }

    /// Makes sure the VM for this owner exists and runs: wakes a paused one, replaces one the provider no longer knows, or starts a new one.
    /// Under `isolated_per_agent` a crewmate's VM begins as a fork of its parent's VM when the provider can fork.
    async fn ensure_instance(
        &self,
        profile: &SandboxProfile,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        parent_worker_id: Option<&WorkerId>,
        slot: Reservation,
    ) -> Result<(SandboxInstance, Arc<dyn SandboxDriver>, Arc<DriverContext>), StartError> {
        let driver = self.driver(profile.kind)?;
        let ctx = Arc::new(self.context(profile)?);
        let ws = &profile.workspace_id;
        let owner = match profile.topology {
            SandboxTopology::SharedCaptain => None,
            SandboxTopology::IsolatedPerAgent => worker_id,
        };
        let lock = self.owner_lock(format!(
            "{}/{}/{}",
            profile.id.as_str(),
            mission_id.as_str(),
            owner.map_or("", WorkerId::as_str)
        ));
        let _guard = lock.lock().await;

        if let Some(existing) =
            self.store
                .find_sandbox_instance(ws, &profile.id, mission_id, owner)?
        {
            // Serialize inspection and wake with manual power operations. Re-read
            // after acquiring the lock since a pause may have freed this slot.
            let power = self.owner_lock(existing.id.as_str().to_owned());
            let _power = power.lock().await;
            let existing = self.store.get_sandbox_instance(ws, &existing.id)?;
            if !slot.reserved() && existing.state.needs_wake() {
                return Err(StartError::Retry);
            }
            match driver.inspect(&ctx, &existing.provider_vm_id).await {
                Ok(info) if info.state.is_gone() => {
                    self.store.delete_sandbox_instance(ws, &existing.id)?;
                    self.forget_sync_state(&existing.id);
                }
                Ok(info) => {
                    if info.state.needs_wake() && !slot.reserved() {
                        self.store.update_sandbox_instance(
                            ws,
                            &existing.id,
                            &Self::info_update(&existing, &info, false),
                        )?;
                        self.notify_slots(mission_id);
                        return Err(StartError::Retry);
                    }
                    let woken = if info.state.needs_wake() {
                        driver.resume(&ctx, &existing.provider_vm_id).await
                    } else {
                        Ok(info)
                    };
                    let ready = match woken {
                        Ok(info) => Self::wait_running(driver.as_ref(), &ctx, info).await,
                        Err(err) => Err(err),
                    };
                    return match ready {
                        Ok(info) => {
                            let instance = slot.commit(|| {
                                self.store.update_sandbox_instance(
                                    ws,
                                    &existing.id,
                                    &Self::info_update(&existing, &info, true),
                                )
                            })?;
                            Ok((instance, driver, ctx))
                        }
                        Err(err) => {
                            self.record_failure(&existing, &err);
                            Err(err.into())
                        }
                    };
                }
                // why: a VM that expired at the provider is replaced, so the agent keeps working from the host copy of its files
                Err(err) if err.code == ErrorCode::NotFound => {
                    self.store.delete_sandbox_instance(ws, &existing.id)?;
                    self.forget_sync_state(&existing.id);
                }
                Err(err) => {
                    self.record_failure(&existing, &err);
                    return Err(err.into());
                }
            }
        }

        if !slot.reserved() {
            self.notify_slots(mission_id);
            return Err(StartError::Retry);
        }
        let spec = Self::create_spec(profile, mission_id, owner, None)?;
        let source = if owner.is_some() && profile.capabilities.fork {
            let from_parent = match parent_worker_id {
                Some(parent) => {
                    self.store
                        .find_sandbox_instance(ws, &profile.id, mission_id, Some(parent))?
                }
                None => None,
            };
            match from_parent {
                Some(found) => Some(found),
                None => self
                    .store
                    .find_sandbox_instance(ws, &profile.id, mission_id, None)?,
            }
        } else {
            None
        };
        let (started, forked_from) = match &source {
            Some(parent) => match driver.fork(&ctx, &parent.provider_vm_id, &spec).await {
                Ok(info) => (info, Some(parent.id.clone())),
                // why: a parent VM that cannot be copied right now must not stop the crewmate; it starts clean and gets the workspace through sync
                Err(err) => {
                    tracing::warn!(
                        profile = profile.id.as_str(),
                        error = %err.message,
                        "forking the parent sandbox failed; starting a fresh VM"
                    );
                    (driver.create(&ctx, &spec).await?, None)
                }
            },
            None => (driver.create(&ctx, &spec).await?, None),
        };
        let vm_id = validate_sandbox_vm_ref(&started.vm_id)?.to_string();
        // Publish a starting row as soon as we have a provider id. From here
        // through boot and guest setup, even an interrupted teardown is visible
        // and counted until the provider confirms destruction.
        let row = NewSandboxInstance {
            workspace_id: ws.clone(),
            profile_id: profile.id.clone(),
            mission_id: mission_id.clone(),
            worker_id: owner.cloned(),
            provider_kind: profile.kind,
            provider_vm_id: vm_id.clone(),
            provider_vm_name: started.name.clone(),
            state: SandboxState::Starting,
            preview_url: started.preview_url.clone(),
            vcpu: started.vcpu.or(spec.vcpu),
            memory_mib: started.memory_mib.or(spec.memory_mib),
            disk_gib: started.disk_gib.or(spec.disk_gib),
            forked_from,
            detached: false,
        };
        let instance = match slot.commit(|| self.store.insert_sandbox_instance(&row)) {
            Ok(instance) => instance,
            Err(err) => {
                let _ = driver.destroy(&ctx, &vm_id).await;
                return Err(StartError::Permanent(err));
            }
        };
        let power = self.owner_lock(instance.id.as_str().to_owned());
        let _power = power.lock().await;
        let ready = match Self::wait_running(driver.as_ref(), &ctx, started).await {
            Ok(info) => info,
            Err(err) => {
                self.destroy_row(&instance, driver.as_ref(), &ctx)
                    .await
                    .map_err(StartError::Permanent)?;
                return Err(err.into());
            }
        };
        if let Err(err) = Self::prepare_guest(driver.as_ref(), &ctx, &vm_id).await {
            self.destroy_row(&instance, driver.as_ref(), &ctx)
                .await
                .map_err(StartError::Permanent)?;
            return Err(StartError::Permanent(err));
        }
        let updated = self.store.update_sandbox_instance(
            ws,
            &instance.id,
            &Self::info_update(&instance, &ready, true),
        )?;
        Ok((updated, driver, ctx))
    }

    /// Creates the workspace and state folders inside a new VM.
    async fn prepare_guest(
        driver: &dyn SandboxDriver,
        ctx: &DriverContext,
        vm_id: &str,
    ) -> Result<(), CaptainError> {
        let script = format!(
            "mkdir -p {} {}/skills {}/bin",
            sh_quote(&ctx.profile.guest_workspace_dir()),
            sh_quote(&ctx.profile.guest_state_dir()),
            sh_quote(&ctx.profile.guest_state_dir()),
        );
        let spec = ExecSpec::shell(script).with_timeout(Duration::from_secs(60));
        let got = exec_collect(driver, ctx, vm_id, &spec, &CancelToken::new(), 64 * 1024).await?;
        if got.outcome.exit_code != 0 {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                ctx.redact(&format!(
                    "The sandbox could not create its workspace folder (exit code {}): {}",
                    got.outcome.exit_code,
                    got.stderr_text().chars().take(200).collect::<String>()
                )),
                "Set `workspace_dir` and `state_dir` in the profile's extra settings to folders the guest user may write.",
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn copy_workspace(
        &self,
        profile: SandboxProfile,
        mission_id: &MissionId,
        instance: SandboxInstance,
        driver: Arc<dyn SandboxDriver>,
        ctx: Arc<DriverContext>,
        skills: &[AttachedSkillRef],
        cancel: &CancelToken,
    ) -> Result<SandboxTurn, CaptainError> {
        let guest_state_dir = profile.guest_state_dir();
        let mut turn = SandboxTurn {
            host_workspace_dir: self.store.shared_workspace_dir(mission_id),
            host_skills_dir: self.store.skills_dir(),
            guest_workspace_dir: profile.guest_workspace_dir(),
            guest_skills_dir: format!("{guest_state_dir}/skills"),
            guest_state_dir,
            profile,
            instance,
            driver,
            ctx,
            pushed: SyncReport::default(),
        };
        let target = turn.target();
        {
            let state = self.sync_state(&turn.instance.id, "workspace");
            let mut state = state.lock().await;
            turn.pushed = push_tree(
                &target,
                &turn.host_workspace_dir,
                &turn.guest_workspace_dir,
                &mut state,
                self.limits,
                cancel,
            )
            .await?;
        }
        for skill in skills {
            let host_dir = PathBuf::from(&skill.disk_path);
            // why: only folders inside the skills library are ever copied, whatever a stored path says
            if !host_dir.starts_with(&turn.host_skills_dir) || !host_dir.is_dir() {
                continue;
            }
            let state = self.sync_state(&turn.instance.id, &format!("skill/{}", skill.slug));
            let mut state = state.lock().await;
            let report = push_tree(
                &target,
                &host_dir,
                &format!("{}/{}", turn.guest_skills_dir, skill.slug),
                &mut state,
                self.limits,
                cancel,
            )
            .await?;
            turn.pushed.merge(report);
        }
        if extra_flag(&turn.profile, "upload_cli") {
            self.upload_cli(&turn).await;
        }
        Ok(turn)
    }

    /// Copies this machine's `helmroom` CLI into the guest when the profile asks for it.
    async fn upload_cli(&self, turn: &SandboxTurn) {
        let Some(path) = crate::supervisor::helmroom_cli_binary() else {
            return;
        };
        let state = self.sync_state(&turn.instance.id, "cli");
        let mut state = state.lock().await;
        if !state.is_empty() {
            return;
        }
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            return;
        };
        let read = tokio::task::spawn_blocking(move || std::fs::read(dir.join(name))).await;
        let Ok(Ok(bytes)) = read else {
            return;
        };
        let dest = format!("{}/helmroom", turn.guest_bin_dir());
        let uploaded = turn
            .driver
            .upload(&turn.ctx, &turn.instance.provider_vm_id, &dest, &bytes)
            .await;
        let marked = match uploaded {
            Ok(()) => exec_collect(
                turn.driver.as_ref(),
                &turn.ctx,
                &turn.instance.provider_vm_id,
                &ExecSpec::shell(format!("chmod +x {}", sh_quote(&dest)))
                    .with_timeout(Duration::from_secs(30)),
                &CancelToken::new(),
                4096,
            )
            .await
            .map(|_| ()),
            Err(err) => Err(err),
        };
        match marked {
            // why: the marker keeps later turns from sending the same binary again
            Ok(()) => {
                let _ = std::mem::replace(&mut *state, SyncState::marked());
            }
            Err(err) => tracing::warn!(
                error = %err.message,
                "copying the helmroom CLI into the sandbox failed"
            ),
        }
    }

    /// Copies what the agent changed in the VM back into the shared workspace.
    pub async fn finish_turn(&self, turn: &SandboxTurn) -> Result<SyncReport, CaptainError> {
        let target = turn.target();
        let state = self.sync_state(&turn.instance.id, "workspace");
        let mut state = state.lock().await;
        let report = pull_tree(
            &target,
            &turn.host_workspace_dir,
            &turn.guest_workspace_dir,
            &mut state,
            self.limits,
            &CancelToken::new(),
        )
        .await;
        let _ = self.store.update_sandbox_instance(
            &turn.instance.workspace_id,
            &turn.instance.id,
            &SandboxInstanceUpdate {
                touch_activity: true,
                ..SandboxInstanceUpdate::default()
            },
        );
        report
    }

    fn authorize_instance(
        principal: &Principal,
        instance: &SandboxInstance,
        write: bool,
    ) -> Result<(), CaptainError> {
        match principal.actor_type {
            ActorType::Operator | ActorType::System => {
                principal.require_mission_access(&instance.mission_id)
            }
            ActorType::Captain => {
                if principal.mission_scope.as_ref() == Some(&instance.mission_id) {
                    Ok(())
                } else {
                    Err(forbidden(
                        "A Captain may only see and manage the sandboxes of its own crew.",
                        "Ask the Captain that owns the sandbox, or a human operator.",
                    ))
                }
            }
            ActorType::Worker => {
                if principal.mission_scope.as_ref() != Some(&instance.mission_id) {
                    return Err(forbidden(
                        "A crewmate may only see the sandboxes of its own crew.",
                        "Ask your Captain or a human operator.",
                    ));
                }
                // why: a crewmate that could pause or destroy the VM its whole crew shares could stop everyone's work
                if write
                    && (instance.worker_id.is_none()
                        || instance.worker_id != principal.worker_scope)
                {
                    return Err(forbidden(
                        "A crewmate may only manage its own sandbox.",
                        "Ask your Captain or a human operator.",
                    ));
                }
                Ok(())
            }
            ActorType::ExternalAgent => Err(forbidden(
                "External agents cannot access sandboxes.",
                "Use an operator, Captain or crewmate token.",
            )),
        }
    }

    /// Lists sandboxes the caller may see. An agent only ever sees its own crew's.
    pub fn list_instances(
        &self,
        principal: &Principal,
        mission_id: Option<&MissionId>,
        worker_id: Option<&WorkerId>,
    ) -> Result<Vec<SandboxInstance>, CaptainError> {
        let scoped = match principal.actor_type {
            ActorType::Operator | ActorType::System => mission_id.cloned(),
            ActorType::Captain | ActorType::Worker => {
                let own = principal.mission_scope.clone().ok_or_else(|| {
                    forbidden(
                        "This token is not tied to a crew.",
                        "Use a Captain or crewmate token.",
                    )
                })?;
                if mission_id.is_some_and(|asked| *asked != own) {
                    return Err(forbidden(
                        "An agent may only list the sandboxes of its own crew.",
                        "Leave out the mission filter.",
                    ));
                }
                Some(own)
            }
            ActorType::ExternalAgent => {
                return Err(forbidden(
                    "External agents cannot access sandboxes.",
                    "Use an operator, Captain or crewmate token.",
                ));
            }
        };
        if let Some(mission) = &scoped {
            principal.require_mission_access(mission)?;
        }
        self.store
            .list_sandbox_instances(&principal.workspace_id, scoped.as_ref(), worker_id)
    }

    pub fn get_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
    ) -> Result<SandboxInstance, CaptainError> {
        let instance = self
            .store
            .get_sandbox_instance(&principal.workspace_id, id)?;
        Self::authorize_instance(principal, &instance, false)?;
        Ok(instance)
    }

    /// Loads what an action on a sandbox needs, after checking the caller may do it and the provider can.
    fn prepare_action(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
        needs: fn(&SandboxCapabilities) -> bool,
        what: &str,
    ) -> Result<
        (
            SandboxInstance,
            SandboxProfile,
            Arc<dyn SandboxDriver>,
            DriverContext,
        ),
        CaptainError,
    > {
        let instance = self
            .store
            .get_sandbox_instance(&principal.workspace_id, id)?;
        Self::authorize_instance(principal, &instance, true)?;
        let profile = self
            .store
            .get_sandbox_profile(&instance.workspace_id, &instance.profile_id)?;
        if !needs(&profile.capabilities) {
            return Err(unsupported(profile.kind, what));
        }
        let driver = self.driver(profile.kind)?;
        let ctx = self.context(&profile)?;
        Ok((instance, profile, driver, ctx))
    }

    fn audit(
        &self,
        principal: &Principal,
        action: &str,
        instance: &SandboxInstance,
        summary: &str,
    ) {
        let _ = self.store.audit_sandbox_action(
            principal,
            action,
            instance.id.as_str(),
            &format!(
                "{summary} ({} VM {})",
                instance.provider_kind.as_str(),
                instance.provider_vm_id
            ),
        );
    }

    fn after_action(
        &self,
        instance: &SandboxInstance,
        result: Result<VmInfo, CaptainError>,
    ) -> Result<SandboxInstance, CaptainError> {
        match result {
            Ok(info) => self.store.update_sandbox_instance(
                &instance.workspace_id,
                &instance.id,
                &Self::info_update(instance, &info, false),
            ),
            Err(err) => {
                self.record_failure(instance, &err);
                Err(err)
            }
        }
    }

    pub async fn pause_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
    ) -> Result<SandboxInstance, CaptainError> {
        self.get_instance(principal, id)?;
        let power = self.owner_lock(id.as_str().to_owned());
        let _power = power.lock().await;
        let (instance, _, driver, ctx) =
            self.prepare_action(principal, id, |caps| caps.pause_resume, "pause")?;
        let result = driver.pause(&ctx, &instance.provider_vm_id).await;
        let updated = self.after_action(&instance, result)?;
        self.notify_slots(&instance.mission_id);
        self.audit(
            principal,
            "sandbox.instance.pause",
            &instance,
            "Paused sandbox",
        );
        Ok(updated)
    }

    pub async fn resume_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
    ) -> Result<SandboxInstance, CaptainError> {
        self.get_instance(principal, id)?;
        let power = self.owner_lock(id.as_str().to_owned());
        let _power = power.lock().await;
        let (instance, _, driver, ctx) =
            self.prepare_action(principal, id, |caps| caps.pause_resume, "resume")?;
        let slot = self.manual_slot(&instance, false)?;
        let result = match driver.resume(&ctx, &instance.provider_vm_id).await {
            Ok(info) => Self::wait_running(driver.as_ref(), &ctx, info).await,
            Err(err) => Err(err),
        };
        let updated = slot.commit(|| self.after_action(&instance, result))?;
        self.audit(
            principal,
            "sandbox.instance.resume",
            &instance,
            "Resumed sandbox",
        );
        Ok(updated)
    }

    /// Starts a copy of a sandbox. No agent runs in the copy; it can be inspected, exposed and destroyed.
    pub async fn fork_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
        name: Option<&str>,
    ) -> Result<SandboxInstance, CaptainError> {
        let (instance, profile, driver, ctx) =
            self.prepare_action(principal, id, |caps| caps.fork, "fork")?;
        let requested_name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => Some(validate_sandbox_vm_ref(name)?.to_ascii_lowercase()),
            None => None,
        };
        let spec = Self::create_spec(
            &profile,
            &instance.mission_id,
            instance.worker_id.as_ref(),
            requested_name.clone(),
        )?;
        let slot = self.manual_slot(&instance, true)?;
        let started = driver.fork(&ctx, &instance.provider_vm_id, &spec).await?;
        let vm_id = validate_sandbox_vm_ref(&started.vm_id)?.to_string();
        // why: not every provider names a copy as asked, and the name someone typed is how they will look for it
        let vm_name = requested_name.unwrap_or_else(|| started.name.clone());
        let inserted = slot.commit(|| {
            self.store.insert_sandbox_instance(&NewSandboxInstance {
                workspace_id: instance.workspace_id.clone(),
                profile_id: instance.profile_id.clone(),
                mission_id: instance.mission_id.clone(),
                worker_id: instance.worker_id.clone(),
                provider_kind: instance.provider_kind,
                provider_vm_id: vm_id.clone(),
                provider_vm_name: vm_name,
                state: started.state,
                preview_url: started.preview_url.clone(),
                vcpu: started.vcpu.or(instance.vcpu),
                memory_mib: started.memory_mib.or(instance.memory_mib),
                disk_gib: started.disk_gib.or(instance.disk_gib),
                forked_from: Some(instance.id.clone()),
                detached: true,
            })
        });
        let fork = match inserted {
            Ok(fork) => fork,
            Err(err) => {
                let _ = driver.destroy(&ctx, &vm_id).await;
                return Err(err);
            }
        };
        self.audit(
            principal,
            "sandbox.instance.fork",
            &instance,
            "Forked sandbox",
        );
        Ok(fork)
    }

    pub async fn snapshot_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
        name: Option<&str>,
    ) -> Result<SandboxSnapshotResponse, CaptainError> {
        let (instance, _, driver, ctx) = self.prepare_action(
            principal,
            id,
            SandboxCapabilities::can_snapshot,
            "snapshots",
        )?;
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => validate_sandbox_vm_ref(name)?.to_string(),
            None => format!("snap-{}", self.store.now().unix_secs()),
        };
        let taken = driver.snapshot(&ctx, &instance.provider_vm_id, &name).await;
        let snapshot = match taken {
            Ok(snapshot) => snapshot,
            Err(err) => {
                self.record_failure(&instance, &err);
                return Err(err);
            }
        };
        self.audit(
            principal,
            "sandbox.instance.snapshot",
            &instance,
            "Snapshotted sandbox",
        );
        Ok(SandboxSnapshotResponse {
            instance_id: instance.id,
            snapshot_id: snapshot.snapshot_id,
            name: snapshot.name,
        })
    }

    pub async fn restore_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
        snapshot_id: &str,
    ) -> Result<SandboxInstance, CaptainError> {
        self.get_instance(principal, id)?;
        let power = self.owner_lock(id.as_str().to_owned());
        let _power = power.lock().await;
        let (instance, _, driver, ctx) = self.prepare_action(
            principal,
            id,
            |caps| caps.snapshot_restore,
            "restoring a snapshot",
        )?;
        let snapshot_id = validate_sandbox_vm_ref(snapshot_id.trim())?;
        let slot = self.manual_slot(&instance, false)?;
        let result = match driver
            .restore(&ctx, &instance.provider_vm_id, snapshot_id)
            .await
        {
            Ok(info) => Self::wait_running(driver.as_ref(), &ctx, info).await,
            Err(err) => Err(err),
        };
        let updated = slot.commit(|| self.after_action(&instance, result))?;
        // why: the workspace on this machine stays the truth; with the record of what the guest holds gone, the next turn copies every file in again instead of copying the older guest files out over newer ones
        self.forget_sync_state(&instance.id);
        self.audit(
            principal,
            "sandbox.instance.restore",
            &instance,
            "Restored sandbox from a snapshot",
        );
        Ok(updated)
    }

    pub async fn expose_port(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
        port: u16,
        public: bool,
    ) -> Result<SandboxExposedPortResponse, CaptainError> {
        if port == 0 {
            return Err(invalid(
                "Port 0 cannot be exposed.",
                "Pass the port the program in the sandbox listens on.",
            ));
        }
        // why: an address anyone on the internet can open is a decision for a person, not for an agent
        if public
            && !matches!(
                principal.actor_type,
                ActorType::Operator | ActorType::System
            )
        {
            return Err(forbidden(
                "Only a human operator may expose a sandbox port publicly.",
                "Expose it without `public`, or ask a human operator.",
            ));
        }
        let (instance, _, driver, ctx) =
            self.prepare_action(principal, id, |caps| caps.expose_port, "exposing a port")?;
        let exposed = match driver
            .expose_port(&ctx, &instance.provider_vm_id, port, public)
            .await
        {
            Ok(exposed) => exposed,
            Err(err) => {
                self.record_failure(&instance, &err);
                return Err(err);
            }
        };
        // why: `preview_url` is the VM's own address; a port's address goes back to the caller and never replaces it
        self.audit(
            principal,
            "sandbox.instance.expose_port",
            &instance,
            &format!(
                "Exposed port {port}{}",
                if public { " publicly" } else { "" }
            ),
        );
        Ok(SandboxExposedPortResponse {
            instance_id: instance.id,
            port: exposed.port,
            url: exposed.url,
            public: exposed.public,
        })
    }

    pub async fn destroy_instance(
        &self,
        principal: &Principal,
        id: &SandboxInstanceId,
    ) -> Result<DestroySandboxResponse, CaptainError> {
        self.get_instance(principal, id)?;
        let power = self.owner_lock(id.as_str().to_owned());
        let _power = power.lock().await;
        let (instance, _, driver, ctx) = self.prepare_action(principal, id, |_| true, "destroy")?;
        self.destroy_row(&instance, driver.as_ref(), &ctx).await?;
        self.audit(
            principal,
            "sandbox.instance.destroy",
            &instance,
            "Destroyed sandbox",
        );
        Ok(DestroySandboxResponse {
            destroyed: true,
            id: instance.id,
        })
    }

    /// Destroys a VM and forgets its row. On failure the row stays, marked failed, so the VM can still be found.
    async fn destroy_row(
        &self,
        instance: &SandboxInstance,
        driver: &dyn SandboxDriver,
        ctx: &DriverContext,
    ) -> Result<(), CaptainError> {
        let _ = self.store.update_sandbox_instance(
            &instance.workspace_id,
            &instance.id,
            &SandboxInstanceUpdate {
                state: Some(SandboxState::Destroying),
                ..SandboxInstanceUpdate::default()
            },
        );
        let outcome = tokio::time::timeout(
            TEARDOWN_TIMEOUT,
            driver.destroy(ctx, &instance.provider_vm_id),
        )
        .await
        .unwrap_or_else(|_| {
            Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!(
                    "The provider did not confirm destroying the sandbox within {} seconds.",
                    TEARDOWN_TIMEOUT.as_secs()
                ),
                "Check the provider's console and remove the VM there if it still exists.",
            ))
        });
        match outcome {
            Ok(()) => {
                self.store
                    .delete_sandbox_instance(&instance.workspace_id, &instance.id)?;
                self.forget_sync_state(&instance.id);
                self.notify_slots(&instance.mission_id);
                Ok(())
            }
            Err(err) => {
                let _ = self.store.update_sandbox_instance(
                    &instance.workspace_id,
                    &instance.id,
                    &SandboxInstanceUpdate {
                        state: Some(SandboxState::Failed),
                        last_error: Some(Some(format!("destroy failed: {}", err.message))),
                        ..SandboxInstanceUpdate::default()
                    },
                );
                Err(err)
            }
        }
    }

    /// Destroys the given VMs at their providers and forgets them. Returns how many were destroyed.
    // why: takes rows instead of owners because removing a Captain or crewmate removes its instance rows with it, so the caller reads them first and destroys the VMs once the removal went through
    pub async fn destroy_collected(&self, instances: Vec<SandboxInstance>) -> usize {
        let mut destroyed = 0;
        for instance in instances {
            let prepared = self
                .store
                .get_sandbox_profile(&instance.workspace_id, &instance.profile_id)
                .and_then(|profile| {
                    let driver = self.driver(profile.kind)?;
                    let ctx = self.context(&profile)?;
                    Ok((driver, ctx))
                });
            let result = match prepared {
                Ok((driver, ctx)) => self.destroy_row(&instance, driver.as_ref(), &ctx).await,
                Err(err) => Err(err),
            };
            match result {
                Ok(()) => destroyed += 1,
                // why: the VM id is logged because the row may be removed with its Captain, and someone has to be able to find the VM
                Err(err) => tracing::warn!(
                    instance = instance.id.as_str(),
                    provider = instance.provider_kind.as_str(),
                    vm = instance.provider_vm_id.as_str(),
                    error = %err.message,
                    "destroying a sandbox VM failed; remove it at the provider"
                ),
            }
        }
        destroyed
    }

    /// The VMs owned by these crewmates.
    #[must_use]
    pub fn instances_of_workers(
        &self,
        workspace_id: &WorkspaceId,
        worker_ids: &[WorkerId],
    ) -> Vec<SandboxInstance> {
        if !self.has_profiles() {
            return Vec::new();
        }
        let mut instances = Vec::new();
        for worker in worker_ids {
            if let Ok(found) = self
                .store
                .list_sandbox_instances(workspace_id, None, Some(worker))
            {
                instances.extend(found);
            }
        }
        instances
    }

    /// Every VM of a Captain and its crew.
    #[must_use]
    pub fn instances_of_mission(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> Vec<SandboxInstance> {
        if !self.has_profiles() {
            return Vec::new();
        }
        self.store
            .list_sandbox_instances(workspace_id, Some(mission_id), None)
            .unwrap_or_default()
    }

    /// Destroys the VMs owned by these crewmates.
    pub async fn teardown_workers(
        &self,
        workspace_id: &WorkspaceId,
        worker_ids: &[WorkerId],
    ) -> usize {
        let instances = self.instances_of_workers(workspace_id, worker_ids);
        self.destroy_collected(instances).await
    }

    /// Destroys every VM of a Captain and its crew.
    pub async fn teardown_mission(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> usize {
        let instances = self.instances_of_mission(workspace_id, mission_id);
        self.destroy_collected(instances).await
    }
}
