//! Owns sandbox profiles and the VMs started from them: who may change what, when a VM is created, woken, forked or destroyed.

mod policy;
pub use policy::TurnPlacement;
use policy::{MissionSlots, Reservation, StartError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use helmroom_core::platform::{expand_home_from, home_dir_from};
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::{
    CreateSandboxProfileRequest, DestroySandboxResponse, ProbeSandboxPreviewRequest,
    SANDBOX_CLI_LOGIN_PROVIDERS, SANDBOX_SECRET_MAX_BYTES, SandboxCapabilities,
    SandboxDetectResponse, SandboxExposedPortResponse, SandboxInstance, SandboxInstanceId,
    SandboxKind, SandboxProbePreviewResponse, SandboxProbeResponse, SandboxProfile,
    SandboxProfileId, SandboxSnapshotResponse, SandboxState, SandboxTopology,
    UpdateSandboxProfileRequest, validate_guest_home_dir, validate_guest_path,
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

use super::auth_sync::{self, DetectSeat, GUEST_CREDENTIAL_ENV, LoginIssue, LoginSeat};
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
/// How long one of the small commands around a login copy may take in a guest.
const LOGIN_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Prints the `HOME` that commands are given in a guest.
// why: no shell is asked, because a shell may fill in a home of its own when it is given none; only what the VM really hands to a command counts, since that is what the provider CLI will see
const GUEST_HOME_COMMAND: [&str; 2] = ["printenv", "HOME"];
/// How a login command says that the login folder really lies in the folder that is copied back to this machine.
const LOGIN_IN_WORKSPACE_EXIT: i32 = 64;
/// Makes the login folder and the folder its files arrive in, both open to their owner only, and removes what must not stay: files left over in the arrival folder, and optional login files the new login does not have. Ends with [`LOGIN_IN_WORKSPACE_EXIT`], before anything is changed, when either folder really lies in the workspace folder.
// why: both folders are closed before a file is written, so a login is never readable by another guest user, not even on its way; a provider that opens the folder it writes into opens only the arrival folder, which lies inside the closed one. Where the folders really are is asked in the guest, because an image may make its login folder a link into the workspace, which no comparison of names would show
const PREPARE_LOGIN_SCRIPT: &str = r#"dir=$1; stage=$2; ws=$3; shift 3; mkdir -p "$stage" || exit 1; there=$(cd "$ws" 2>/dev/null && pwd -P) || there=; if [ -n "$there" ]; then for place in "$dir" "$stage"; do here=$(cd "$place" && pwd -P) || exit 1; case "$here/" in "$there"/*) rmdir "$stage" 2>/dev/null; exit 64;; esac; done; fi; chmod 700 "$dir" "$stage" || exit 1; for stale in "$@"; do rm -f "$stale" || exit 1; done"#;
/// Moves the arrived login files into place, each in one step, closed to everyone but their owner, and writes down whose login the folder holds.
// why: a file is renamed into place, so a CLI that reads its login at that moment gets the old one or the new one and never half of either. The marker says "being replaced" before the first file moves and names the account only after the last, so it never names an account whose login is not what the folder holds
const SEAL_LOGIN_SCRIPT: &str = r#"dir=$1; stage=$2; marker=$3; account=$4; shift 4; printf '%s\n' '(copying)' > "$marker" && chmod 600 "$marker" || exit 1; for name in "$@"; do chmod 600 "$stage/$name" && mv -f "$stage/$name" "$dir/$name" || exit 1; done; chmod 700 "$dir" && printf '%s\n' "$account" > "$marker" || exit 1; rmdir "$stage" 2>/dev/null; exit 0"#;
/// Removes a login that was copied into a guest for another account than the one named. A login with no marker beside it came with the VM and is left alone.
const DROP_OTHER_LOGIN_SCRIPT: &str = r#"marker=$1; account=$2; shift 2; [ -f "$marker" ] || exit 0; held=$(cat "$marker") || exit 1; [ "$held" = "$account" ] && exit 0; rm -f "$@" && rm -f "$marker""#;

/// The login of one account that a VM holds, as it was last copied there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SyncedLogin {
    account_id: String,
    digest: [u8; 32],
    /// Unique to this copy, so a login that was replaced and put back is told from one that never changed.
    generation: u64,
}

/// What is known about the login of one provider in one VM.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum HeldLogin {
    /// Nothing, as after a restart of the daemon. The guest is asked or written before anything is relied on.
    #[default]
    NotKnown,
    /// The guest holds no login that was copied for another account than this one.
    NoneOfAnother { account_id: String },
    /// The guest holds this login, copied by this daemon.
    Copied(SyncedLogin),
}

impl HeldLogin {
    /// True when a turn of `account_id` that has nothing to copy can start without looking into the guest.
    fn is_settled_for(&self, account_id: &str) -> bool {
        match self {
            Self::NotKnown => false,
            Self::NoneOfAnother { account_id: known } => known == account_id,
            Self::Copied(synced) => synced.account_id == account_id,
        }
    }
}

#[derive(Debug, Default)]
struct LoginRecord {
    held: HeldLogin,
    /// Goes up whenever the record is thrown away, so a copy that was under way then does not write its result into it.
    forgotten: u64,
}

/// The login of one provider in one VM: what is known about it, and the right to change it.
#[derive(Debug, Default)]
struct LoginSlot {
    /// Held while a login is written or removed in the guest, so two turns never change the same files at once.
    busy: AsyncMutex<()>,
    record: Mutex<LoginRecord>,
}

impl LoginSlot {
    fn holding(synced: SyncedLogin) -> Self {
        Self {
            busy: AsyncMutex::new(()),
            record: Mutex::new(LoginRecord {
                held: HeldLogin::Copied(synced),
                forgotten: 0,
            }),
        }
    }

    fn forget(&self) {
        let mut record = self.record.lock();
        record.held = HeldLogin::NotKnown;
        record.forgotten += 1;
    }

    /// Writes down what a copy or a check found, unless the record was thrown away while it ran.
    fn note(&self, forgotten: u64, held: HeldLogin) {
        let mut record = self.record.lock();
        if record.forgotten == forgotten {
            record.held = held;
        }
    }
}

/// How the program a turn of a provider starts is found on this machine when its account names none.
pub type CliProgramLookup = Arc<dyn Fn(ProviderPlan) -> Option<PathBuf> + Send + Sync>;

/// Which login a turn wants in its VM: the account's id, and where that account's CLI keeps its login on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginSource {
    /// Empty when the turn runs without a connected account.
    pub account_id: String,
    pub seat: LoginSeat,
}

/// What became of a turn's CLI login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginSyncOutcome {
    /// The login files were written in the VM.
    Copied { files: usize },
    /// The VM already holds this account's login, unchanged since it was copied.
    AlreadyThere,
    /// Nothing was copied, for a reason that does not stop the turn.
    Skipped(LoginIssue),
}

/// Where a provider's login lives in a guest: every path Helmroom writes, moves or removes there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GuestLoginPlaces {
    dir: String,
    stage: String,
    marker: String,
    /// Every login file of the provider, whether this login has it or not.
    files: Vec<String>,
}

impl GuestLoginPlaces {
    fn new(home: &str, provider: ProviderPlan, dir_name: &str) -> Result<Self, CaptainError> {
        let home = plain_guest_path(home);
        let dir = format!("{home}/{dir_name}");
        let places = Self {
            stage: format!("{dir}/{}", auth_sync::LOGIN_STAGE_NAME),
            marker: format!("{dir}/{}", auth_sync::LOGIN_MARKER_NAME),
            files: auth_sync::login_files(provider)
                .iter()
                .map(|spec| format!("{home}/{}", spec.guest_rel))
                .collect(),
            dir,
        };
        for path in places.all() {
            validate_guest_path(path)?;
        }
        Ok(places)
    }

    fn all(&self) -> impl Iterator<Item = &String> {
        [&self.dir, &self.stage, &self.marker]
            .into_iter()
            .chain(&self.files)
    }

    /// Where a login file arrives before it is moved into place.
    fn staged(&self, name: &str) -> String {
        format!("{}/{name}", self.stage)
    }

    /// True when any of it lies in `workspace`, the folder that is copied back to this machine after every turn.
    fn touches(&self, workspace: &str) -> bool {
        self.all().any(|path| guest_path_is_within(path, workspace))
    }
}

/// What a turn is told when its login would land in the folder that is copied back to this machine.
fn login_in_workspace() -> CaptainError {
    CaptainError::new(
        ErrorCode::Conflict,
        "The folder for the CLI login in the VM lies inside the synced workspace folder, so the login was not copied there.",
        "Set `workspace_dir` in the profile's extra settings to a folder that does not hold the home folder of the VM's user, such as /home/user/workspace, or turn CLI login sync off.",
    )
}

/// A guest path as the guest reads it: a run of `/` is one, and none stands at the end.
fn plain_guest_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for part in path.split('/').filter(|part| !part.is_empty()) {
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// True when the guest path `path` is `dir` or lies below it.
fn guest_path_is_within(path: &str, dir: &str) -> bool {
    let (path, dir) = (plain_guest_path(path), plain_guest_path(dir));
    dir == "/"
        || path == dir
        || path
            .strip_prefix(dir.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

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
    /// The CLI login each VM holds per provider. In memory only: after a restart every login is copied once more.
    // why: one slot per VM and provider, so a second account of the same provider replaces the first one's file and is known to have done so
    login_syncs: Mutex<HashMap<(SandboxInstanceId, ProviderPlan), Arc<LoginSlot>>>,
    /// The home folder of each VM's user, asked once per VM.
    guest_homes: Mutex<HashMap<SandboxInstanceId, String>>,
    login_generation: AtomicU64,
    limits: SyncLimits,
    /// How the daemon's own environment is read: for a credential variable, and for `PATH` when the host is scanned.
    host_env: RwLock<HostEnvLookup>,
    /// How the program a turn of a provider starts is found when its account names none.
    cli_programs: RwLock<CliProgramLookup>,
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
            login_syncs: Mutex::new(HashMap::new()),
            guest_homes: Mutex::new(HashMap::new()),
            login_generation: AtomicU64::new(1),
            limits: SyncLimits::default(),
            host_env: RwLock::new(process_env()),
            cli_programs: RwLock::new(Arc::new(crate::supervisor::resolve_cli_binary_for_plan)),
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

    /// Replaces how a provider's own program is found on this machine when the host is scanned for CLI logins.
    // why: which launcher a login is judged by depends on what is installed, and a test must not depend on the machine it runs on
    pub fn set_cli_program_lookup(&self, lookup: CliProgramLookup) {
        *self.cli_programs.write() = lookup;
    }

    /// The home folder of the user the daemon runs as, read the way the rest of its environment is.
    fn host_home(&self) -> Option<PathBuf> {
        let env = self.host_env();
        home_dir_from(env("HOME"), env("USERPROFILE"))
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
        let home = self.host_home();
        let accounts = self
            .store
            .list_provider_accounts(&principal.workspace_id, None)?;
        let store = Arc::clone(&self.store);
        let own_program = Arc::clone(&self.cli_programs.read());
        // why: reading every PATH folder and looking for login files is disk work, which must not hold an async worker
        tokio::task::spawn_blocking(move || {
            let mut found = detect_providers(&env);
            let seats = Self::login_seats(&store, &accounts, home.as_deref(), &*own_program);
            found.cli_logins = auth_sync::detect_cli_logins(
                &seats,
                &|provider| Self::login_seat(provider, None, None, &*own_program),
                home.as_deref(),
            );
            found
        })
        .await
        .map_err(|err| {
            CaptainError::new(
                ErrorCode::Internal,
                format!("The host scan did not finish: {err}"),
                "Try again.",
            )
        })
    }

    /// What a turn of `provider` runs as on this machine: the folder it is handed, the program it starts, and where that program looks for others.
    // why: `custom_cli` is the program an account names; without one, and when that one is not installed, a turn starts the provider's own
    fn login_seat(
        provider: ProviderPlan,
        explicit_dir: Option<PathBuf>,
        custom_cli: Option<&str>,
        own_program: &(dyn Fn(ProviderPlan) -> Option<PathBuf> + Send + Sync),
    ) -> LoginSeat {
        let program = custom_cli
            .and_then(crate::supervisor::resolve_cli_command)
            .or_else(|| own_program(provider))
            .unwrap_or_else(|| PathBuf::from(provider.binary_name()));
        LoginSeat {
            provider,
            explicit_dir,
            search_path: crate::supervisor::provider_search_dirs(&program),
            program: Some(program),
        }
    }

    /// Where each connected account's CLI keeps its login on this machine, for the providers whose login is a file.
    // why: this is what `resolve_account_execution` hands a turn of the account on this machine, so what is reported as copyable is the login the account really uses, and what a turn then copies
    fn login_seats(
        store: &CaptainStore,
        accounts: &[helmroom_core::types::ProviderAccount],
        home: Option<&Path>,
        own_program: &(dyn Fn(ProviderPlan) -> Option<PathBuf> + Send + Sync),
    ) -> Vec<DetectSeat> {
        accounts
            .iter()
            .filter(|account| {
                account.enabled && SANDBOX_CLI_LOGIN_PROVIDERS.contains(&account.provider)
            })
            .map(|account| {
                let dir = account.config_dir.trim();
                let cli = account.cli_command.trim();
                let explicit_dir = match account.provider {
                    // why: a turn of a Gemini account is handed no folder, whatever the account names
                    ProviderPlan::Gemini => None,
                    _ if !dir.is_empty() => Some(expand_home_from(dir, home)),
                    // why: a Claude account with neither a folder nor a wrapper runs in a folder Helmroom keeps for it
                    ProviderPlan::Claude if cli.is_empty() => {
                        Some(store.managed_profile_dir(ProviderPlan::Claude, account.id.as_str()))
                    }
                    _ => None,
                };
                DetectSeat {
                    account_id: account.id.as_str().to_string(),
                    seat: Self::login_seat(
                        account.provider,
                        explicit_dir,
                        (!cli.is_empty()).then_some(cli),
                        own_program,
                    ),
                    token_forwarded: account.has_secret
                        && GUEST_CREDENTIAL_ENV.contains(&account.env_var_name.trim()),
                }
            })
            .collect()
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

    /// Forgets everything that was copied into a VM that is gone.
    fn forget_sync_state(&self, instance: &SandboxInstanceId) {
        self.forget_workspace_sync(instance);
        self.forget_logins(instance);
        self.login_syncs
            .lock()
            .retain(|(owner, _), _| owner != instance);
    }

    fn forget_workspace_sync(&self, instance: &SandboxInstanceId) {
        let prefix = format!("{}/", instance.as_str());
        self.sync_states
            .lock()
            .retain(|key, _| !key.starts_with(&prefix));
    }

    /// Forgets what a VM holds of any login, and where its user's home is.
    // why: the records stay in place, so a copy that is under way still keeps other turns from writing beside it, and cannot note itself down once it is done
    fn forget_logins(&self, instance: &SandboxInstanceId) {
        let slots: Vec<Arc<LoginSlot>> = self
            .login_syncs
            .lock()
            .iter()
            .filter(|((owner, _), _)| owner == instance)
            .map(|(_, slot)| Arc::clone(slot))
            .collect();
        for slot in slots {
            slot.forget();
        }
        self.guest_homes.lock().remove(instance);
    }

    fn login_slot(&self, instance: &SandboxInstanceId, provider: ProviderPlan) -> Arc<LoginSlot> {
        Arc::clone(
            self.login_syncs
                .lock()
                .entry((instance.clone(), provider))
                .or_default(),
        )
    }

    /// The logins a VM holds right now. One that is being written at this moment is left out.
    fn held_logins(&self, instance: &SandboxInstanceId) -> Vec<(ProviderPlan, SyncedLogin)> {
        let slots: Vec<(ProviderPlan, Arc<LoginSlot>)> = self
            .login_syncs
            .lock()
            .iter()
            .filter(|((owner, _), _)| owner == instance)
            .map(|((_, provider), slot)| (*provider, Arc::clone(slot)))
            .collect();
        slots
            .into_iter()
            .filter_map(|(provider, slot)| match &slot.record.lock().held {
                HeldLogin::Copied(synced) => Some((provider, synced.clone())),
                HeldLogin::NotKnown | HeldLogin::NoneOfAnother { .. } => None,
            })
            .collect()
    }

    /// Records that a fresh copy of a VM holds the logins its parent held when it was copied.
    // why: the copy's disk already has the files, so its first turn need not send them again. Only a login that was whole before the copy was taken and untouched after it counts, so a copy taken during a write inherits nothing
    fn inherit_logins(
        &self,
        parent: &SandboxInstanceId,
        held_before: &[(ProviderPlan, SyncedLogin)],
        child: &SandboxInstanceId,
    ) {
        if held_before.is_empty() {
            return;
        }
        let held_after = self.held_logins(parent);
        let parent_home = self.guest_homes.lock().get(parent).cloned();
        let mut inherited = false;
        {
            let mut slots = self.login_syncs.lock();
            for (provider, synced) in held_before {
                let unchanged = held_after
                    .iter()
                    .any(|(p, s)| p == provider && s.generation == synced.generation);
                if unchanged {
                    slots.insert(
                        (child.clone(), *provider),
                        Arc::new(LoginSlot::holding(synced.clone())),
                    );
                    inherited = true;
                }
            }
        }
        // why: a copy has its parent's disk and its parent's user, so the home the parent's login was written under is the one the copy's CLI reads; knowing it, the copy's first turn has nothing to ask the VM
        if inherited && let Some(home) = parent_home {
            self.guest_homes.lock().insert(child.clone(), home);
        }
    }

    /// Forgets that a VM holds a provider's login, so the next turn copies it again.
    pub fn forget_cli_login(&self, instance: &SandboxInstanceId, provider: ProviderPlan) {
        let slot = self
            .login_syncs
            .lock()
            .get(&(instance.clone(), provider))
            .cloned();
        if let Some(slot) = slot {
            slot.forget();
        }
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
        let mut parent_logins = Vec::new();
        let (started, forked_from) = match &source {
            Some(parent) => {
                parent_logins = self.held_logins(&parent.id);
                match driver.fork(&ctx, &parent.provider_vm_id, &spec).await {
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
                }
            }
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
        // why: said only once the copy runs, so a copy that never came up, and was destroyed above, is not recorded as holding anything
        if let Some(parent) = &updated.forked_from {
            self.inherit_logins(parent, &parent_logins, &updated.id);
        }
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

    /// Runs one of the small fixed scripts around a login copy in the guest. Every path is an argument of its own, never part of the script.
    async fn login_command(
        turn: &SandboxTurn,
        script: &str,
        args: Vec<String>,
        what: &str,
        cancel: &CancelToken,
    ) -> Result<(), CaptainError> {
        let mut argv = vec![
            "sh".to_string(),
            "-c".to_string(),
            script.to_string(),
            "helmroom-login".to_string(),
        ];
        argv.extend(args);
        let spec = ExecSpec::new(argv).with_timeout(LOGIN_COMMAND_TIMEOUT);
        let got = exec_collect(
            turn.driver.as_ref(),
            &turn.ctx,
            &turn.instance.provider_vm_id,
            &spec,
            cancel,
            4096,
        )
        .await?;
        let ended = !got.outcome.timed_out && !got.outcome.canceled;
        if ended && got.outcome.exit_code == 0 {
            return Ok(());
        }
        if ended && got.outcome.exit_code == LOGIN_IN_WORKSPACE_EXIT {
            return Err(login_in_workspace());
        }
        Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            turn.ctx.redact(&format!(
                "{what} failed in the VM (exit code {}): {}",
                got.outcome.exit_code,
                got.stderr_text()
                    .trim()
                    .chars()
                    .take(200)
                    .collect::<String>()
            )),
            "Check that the VM's user may write in its own home folder, or name another one with `guest_home_dir` in the profile's extra settings.",
        ))
    }

    /// The home folder of the user that commands run as in this turn's VM: the one the profile names, else the one the VM reports. `None` when the VM names none that can be used.
    // why: there is no fallback to a guessed folder, because a login written where the CLI does not look helps nobody and may sit where it should not
    async fn guest_home(
        &self,
        turn: &SandboxTurn,
        cancel: &CancelToken,
    ) -> Result<Option<String>, CaptainError> {
        if let Some(named) = turn.profile.guest_home_dir() {
            return Ok(Some(named));
        }
        let known = self.guest_homes.lock().get(&turn.instance.id).cloned();
        if let Some(known) = known {
            return Ok(Some(known));
        }
        let spec = ExecSpec::new(GUEST_HOME_COMMAND).with_timeout(LOGIN_COMMAND_TIMEOUT);
        let got = exec_collect(
            turn.driver.as_ref(),
            &turn.ctx,
            &turn.instance.provider_vm_id,
            &spec,
            cancel,
            8192,
        )
        .await?;
        let reported = got.stdout_text();
        // why: only the line end is dropped; a home with any other blank in it is refused below instead of being quietly shortened to a different folder
        let home = reported.trim_end_matches(['\r', '\n']);
        if got.outcome.exit_code != 0 || got.truncated || validate_guest_home_dir(home).is_err() {
            return Ok(None);
        }
        self.guest_homes
            .lock()
            .insert(turn.instance.id.clone(), home.to_string());
        Ok(Some(home.to_string()))
    }

    /// Makes sure a turn that has no login to copy does not run on one that was copied for another account.
    // why: in a VM that several accounts of one provider share, the login file of the account that ran last is still there; a turn of an account without a login would sign in as that one
    async fn drop_other_login(
        &self,
        turn: &SandboxTurn,
        source: &LoginSource,
        dir_name: &str,
        cancel: &CancelToken,
    ) -> Result<(), CaptainError> {
        let provider = source.seat.provider;
        let slot = self.login_slot(&turn.instance.id, provider);
        let _busy = slot.busy.lock().await;
        let forgotten = {
            let record = slot.record.lock();
            if record.held.is_settled_for(&source.account_id) {
                return Ok(());
            }
            record.forgotten
        };
        // why: a VM that names no home was never given a login under this profile, so there is nothing of Helmroom's to look for
        let Some(home) = self.guest_home(turn, cancel).await? else {
            return Ok(());
        };
        let places = GuestLoginPlaces::new(&home, provider, dir_name)?;
        // why: nothing is ever copied into the synced workspace, so nothing in it is Helmroom's to remove
        if places.touches(&turn.guest_workspace_dir) {
            return Ok(());
        }
        let mut args = vec![places.marker.clone(), source.account_id.clone()];
        args.extend(places.files.iter().cloned());
        Self::login_command(
            turn,
            DROP_OTHER_LOGIN_SCRIPT,
            args,
            "Removing another account's CLI login",
            cancel,
        )
        .await?;
        slot.note(
            forgotten,
            HeldLogin::NoneOfAnother {
                account_id: source.account_id.clone(),
            },
        );
        Ok(())
    }

    /// Copies the local CLI login of a turn's account into its VM, unless the VM already holds it unchanged.
    ///
    /// One way only, from this machine into the guest, and only the files [`auth_sync::login_files`] names for the turn's provider. The caller decides whether the profile asks for it.
    pub async fn sync_cli_login(
        &self,
        turn: &SandboxTurn,
        source: &LoginSource,
        cancel: &CancelToken,
    ) -> Result<LoginSyncOutcome, CaptainError> {
        let provider = source.seat.provider;
        let Some(dir_name) = auth_sync::login_dir_name(provider) else {
            return Ok(LoginSyncOutcome::Skipped(LoginIssue::NoLoginFile));
        };
        let host_home = self.host_home();
        let seat = source.seat.clone();
        // why: finding and reading the file is disk work, which must not hold an async worker
        let read =
            tokio::task::spawn_blocking(move || auth_sync::read_login(&seat, host_home.as_deref()))
                .await
                .map_err(|err| {
                    CaptainError::new(
                        ErrorCode::Internal,
                        format!("Reading the CLI login did not finish: {err}"),
                        "Send your message again.",
                    )
                })?;
        let bundle = match read {
            Ok(bundle) => bundle,
            Err(issue) if issue.stops_turn() => return Err(issue.to_error(provider)),
            Err(issue) => {
                self.drop_other_login(turn, source, dir_name, cancel)
                    .await?;
                return Ok(LoginSyncOutcome::Skipped(issue));
            }
        };

        let Some(home) = self.guest_home(turn, cancel).await? else {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                "The VM did not report a usable home folder for its user, so the CLI login was not copied.",
                "Set `guest_home_dir` in the profile's extra settings to the home folder of the VM's user, such as /home/user.",
            ));
        };
        let places = GuestLoginPlaces::new(&home, provider, dir_name)?;
        // why: the workspace folder is copied back to this machine after every turn, and a login must never travel that way. This is asked on every turn, also when the login is there already, because the workspace folder of a profile can be changed after the copy
        if places.touches(&turn.guest_workspace_dir) {
            return Err(login_in_workspace());
        }

        let slot = self.login_slot(&turn.instance.id, provider);
        // why: held until the files are in place, so two turns in one VM never write the same login at once
        let _busy = slot.busy.lock().await;
        let forgotten = {
            let mut record = slot.record.lock();
            let unchanged = matches!(
                &record.held,
                HeldLogin::Copied(synced)
                    if synced.account_id == source.account_id && synced.digest == bundle.digest
            );
            if unchanged {
                return Ok(LoginSyncOutcome::AlreadyThere);
            }
            // why: nothing counts as copied while files are on their way, so a failed copy is tried again and a fork taken now inherits nothing
            record.held = HeldLogin::NotKnown;
            record.forgotten
        };

        let scrubbed = |err: CaptainError| {
            CaptainError::new(
                err.code,
                bundle.scrub(&err.message),
                bundle.scrub(&err.hint),
            )
        };
        let name_of = |guest_rel: &str| {
            guest_rel
                .rsplit('/')
                .next()
                .unwrap_or(guest_rel)
                .to_string()
        };
        let mut prepare = vec![
            places.dir.clone(),
            places.stage.clone(),
            turn.guest_workspace_dir.clone(),
        ];
        // Whatever an earlier copy that did not finish left in the arrival folder.
        prepare.extend(
            auth_sync::login_files(provider)
                .iter()
                .map(|spec| places.staged(&name_of(spec.guest_rel))),
        );
        // Optional files this login does not have, which another account may have left in place.
        prepare.extend(
            bundle
                .absent
                .iter()
                .map(|rel| format!("{}/{rel}", plain_guest_path(&home))),
        );
        for path in &prepare {
            validate_guest_path(path)?;
        }
        Self::login_command(
            turn,
            PREPARE_LOGIN_SCRIPT,
            prepare,
            "Preparing the CLI login folder",
            cancel,
        )
        .await
        .map_err(scrubbed)?;
        let mut seal = vec![
            places.dir.clone(),
            places.stage.clone(),
            places.marker.clone(),
            source.account_id.clone(),
        ];
        for file in &bundle.files {
            let name = name_of(file.guest_rel);
            turn.driver
                .upload(
                    &turn.ctx,
                    &turn.instance.provider_vm_id,
                    &places.staged(&name),
                    &file.bytes,
                )
                .await
                .map_err(scrubbed)?;
            seal.push(name);
        }
        Self::login_command(
            turn,
            SEAL_LOGIN_SCRIPT,
            seal,
            "Putting the CLI login in place",
            cancel,
        )
        .await
        .map_err(scrubbed)?;

        slot.note(
            forgotten,
            HeldLogin::Copied(SyncedLogin {
                account_id: source.account_id.clone(),
                digest: bundle.digest,
                generation: self.login_generation.fetch_add(1, Ordering::Relaxed),
            }),
        );
        tracing::info!(
            sandbox = turn.instance.id.as_str(),
            provider = provider.id(),
            files = bundle.files.len(),
            "copied a CLI login into the sandbox"
        );
        Ok(LoginSyncOutcome::Copied {
            files: bundle.files.len(),
        })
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
        let parent_logins = self.held_logins(&instance.id);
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
        self.inherit_logins(&instance.id, &parent_logins, &fork.id);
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
        // why: once the provider was asked, the disk may be the snapshot's whether or not the call is reported as done, so no login is taken to be there any more
        self.forget_logins(&instance.id);
        let updated = slot.commit(|| self.after_action(&instance, result))?;
        // why: the workspace on this machine stays the truth; with the record of what the guest holds gone, the next turn copies every file in again instead of copying the older guest files out over newer ones
        self.forget_workspace_sync(&instance.id);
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
