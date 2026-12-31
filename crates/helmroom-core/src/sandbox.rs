//! MicroVM agent sandbox contract: profiles, instances, capabilities and validation.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::{Deserialize, Deserializer, Serialize};
use url::Url;

use crate::clock::Timestamp;
use crate::error::{CaptainError, ErrorCode};
use crate::provider::ProviderPlan;
use crate::security::is_explicit_loopback_host;
use crate::types::{MissionId, WorkerId, WorkspaceId};

pub const SANDBOX_PROFILE_ID_PREFIX: &str = "sbx-";
pub const SANDBOX_INSTANCE_ID_PREFIX: &str = "sbi-";
pub const SANDBOX_NAME_MAX_CHARS: usize = 80;
pub const SANDBOX_SECRET_MAX_BYTES: usize = 8 * 1024;
pub const SANDBOX_EXTRA_CONFIG_MAX_BYTES: usize = 16 * 1024;
pub const SANDBOX_VM_REF_MAX_LEN: usize = 128;
pub const SANDBOX_GUEST_PATH_MAX_LEN: usize = 4096;
pub const SANDBOX_CUSTOM_CLI_PREFIX: &str = "helmroom-sandbox-";
pub const MAX_SANDBOX_PROFILES_PER_WORKSPACE: usize = 64;
/// The most driver programs `GET /v1/sandboxes/detect` lists for `custom_cli`.
pub const MAX_DISCOVERED_SANDBOX_CLIS: usize = 32;
/// The `extra_config_json` key that turns CLI login sync on for a profile. Anything but `true` leaves it off.
pub const SANDBOX_SYNC_CLI_LOGINS_KEY: &str = "sync_cli_logins";
/// The `extra_config_json` key that limits CLI login sync to some providers.
pub const SANDBOX_SYNC_CLI_PROVIDERS_KEY: &str = "sync_cli_providers";
/// The `extra_config_json` key that names the home folder of the guest user, instead of asking the VM for it.
pub const SANDBOX_GUEST_HOME_DIR_KEY: &str = "guest_home_dir";
/// The providers whose local CLI login is a file that can be copied into a VM.
pub const SANDBOX_CLI_LOGIN_PROVIDERS: [ProviderPlan; 4] = [
    ProviderPlan::Codex,
    ProviderPlan::Claude,
    ProviderPlan::Grok,
    ProviderPlan::Gemini,
];

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn parse_prefixed_id(label: &str, prefix: &str, raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    let body = trimmed.strip_prefix(prefix).unwrap_or("");
    let ok = !body.is_empty()
        && trimmed.len() <= 64
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !ok {
        return Err(invalid(
            format!("{label} must look like '{prefix}<letters, digits, _ or ->'"),
            format!(
                "Copy the {label} from `helmroom sandbox profile list --json` or `helmroom sandbox list --json`."
            ),
        ));
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct SandboxProfileId(String);

impl SandboxProfileId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        parse_prefixed_id("sandbox_profile_id", SANDBOX_PROFILE_ID_PREFIX, raw).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for SandboxProfileId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(|err| serde::de::Error::custom(err.message))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPolicyMode {
    Off,
    #[default]
    Inherit,
    On,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPoolRouting {
    #[default]
    FailoverOrder,
    BalanceLoad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPolicyScope {
    #[default]
    CaptainAndCrew,
    CrewOnly,
    CaptainOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxPolicyFallback {
    #[default]
    FailClosed,
    Queue,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MissionSandboxPolicy {
    pub mode: SandboxPolicyMode,
    pub profile_ids: Vec<SandboxProfileId>,
    pub routing: SandboxPoolRouting,
    pub scope: SandboxPolicyScope,
    pub max_parallel: Option<u32>,
    pub fallback: SandboxPolicyFallback,
}

impl MissionSandboxPolicy {
    #[must_use]
    pub fn covers(&self, worker: bool) -> bool {
        match self.scope {
            SandboxPolicyScope::CaptainAndCrew => true,
            SandboxPolicyScope::CrewOnly => worker,
            SandboxPolicyScope::CaptainOnly => !worker,
        }
    }

    pub fn validate(&self) -> Result<(), CaptainError> {
        if self.max_parallel == Some(0) {
            return Err(invalid(
                "Parallel VM limit must be positive.",
                "Use null for no limit.",
            ));
        }
        if (self.mode == SandboxPolicyMode::On) == self.profile_ids.is_empty() {
            return Err(invalid(
                "Choose one or more remote profiles only when sandboxes are on.",
                "Check the mode and profile list.",
            ));
        }
        if self.profile_ids.len() > MAX_SANDBOX_PROFILES_PER_WORKSPACE
            || self
                .profile_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.profile_ids.len()
        {
            return Err(invalid(
                "The sandbox pool has duplicate or too many profiles.",
                "Select each profile only once.",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct SandboxInstanceId(String);

impl SandboxInstanceId {
    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        parse_prefixed_id("sandbox_instance_id", SANDBOX_INSTANCE_ID_PREFIX, raw).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for SandboxInstanceId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(|err| serde::de::Error::custom(err.message))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxKind {
    Local,
    Rackbay,
    Boxd,
    Boat,
    E2b,
    Daytona,
    FlySprites,
    CustomCli,
}

impl SandboxKind {
    pub const ALL: [Self; 8] = [
        Self::Local,
        Self::Rackbay,
        Self::Boxd,
        Self::Boat,
        Self::E2b,
        Self::Daytona,
        Self::FlySprites,
        Self::CustomCli,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Rackbay => "rackbay",
            Self::Boxd => "boxd",
            Self::Boat => "boat",
            Self::E2b => "e2b",
            Self::Daytona => "daytona",
            Self::FlySprites => "fly_sprites",
            Self::CustomCli => "custom_cli",
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Local => "Local host",
            Self::Rackbay => "Rackbay",
            Self::Boxd => "boxd",
            Self::Boat => "boat",
            Self::E2b => "E2B",
            Self::Daytona => "Daytona",
            Self::FlySprites => "Fly Sprites",
            Self::CustomCli => "Custom CLI driver",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        let norm = raw.trim().to_ascii_lowercase().replace('-', "_");
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == norm)
            .or(match norm.as_str() {
                "sprites" | "fly" => Some(Self::FlySprites),
                "custom" => Some(Self::CustomCli),
                _ => None,
            })
            .ok_or_else(|| {
                invalid(
                    format!("Unknown sandbox kind: {raw}"),
                    "Use one of: local, rackbay, boxd, boat, e2b, daytona, fly_sprites, custom_cli.",
                )
            })
    }

    /// Whether agents on this kind run on the Helmroom host itself.
    #[must_use]
    pub const fn is_local(self) -> bool {
        matches!(self, Self::Local)
    }

    /// Whether this kind is driven through a program on the Helmroom host instead of HTTP.
    #[must_use]
    pub const fn uses_cli(self) -> bool {
        matches!(self, Self::Boxd | Self::CustomCli)
    }

    /// The provider's own API address, used when a profile leaves `endpoint_url` empty.
    #[must_use]
    pub const fn default_endpoint_url(self) -> Option<&'static str> {
        match self {
            Self::Boat => Some("https://boat.dev/api/v1"),
            Self::E2b => Some("https://api.e2b.app"),
            Self::Daytona => Some("https://app.daytona.io/api"),
            Self::FlySprites => Some("https://api.sprites.dev/v1"),
            Self::Local | Self::Rackbay | Self::Boxd | Self::CustomCli => None,
        }
    }

    /// The environment variable that conventionally carries this provider's credential.
    #[must_use]
    pub const fn default_auth_env_var(self) -> &'static str {
        match self {
            Self::Local => "",
            Self::Rackbay => "RACKBAY_TOKEN",
            Self::Boxd => "BOXD_TOKEN",
            Self::Boat => "BOAT_API_KEY",
            Self::E2b => "E2B_API_KEY",
            Self::Daytona => "DAYTONA_API_KEY",
            Self::FlySprites => "SPRITES_TOKEN",
            Self::CustomCli => "HELMROOM_SANDBOX_TOKEN",
        }
    }

    /// The provider's own command-line program, when it has one worth looking for on the Helmroom host.
    // why: boxd is driven through its CLI, and boat's CLI is where a person creates an API key; neither is ever run to find out
    #[must_use]
    pub const fn detect_cli_binary(self) -> Option<&'static str> {
        match self {
            Self::Boxd => Some("boxd"),
            Self::Boat => Some("boat"),
            Self::Local
            | Self::Rackbay
            | Self::E2b
            | Self::Daytona
            | Self::FlySprites
            | Self::CustomCli => None,
        }
    }

    /// Where the shared workspace lives inside a guest of this kind.
    // why: hosted providers run commands as an unprivileged user that cannot create `/workspace`
    #[must_use]
    pub const fn default_guest_workspace_dir(self) -> &'static str {
        match self {
            Self::Local | Self::Rackbay | Self::CustomCli => "/workspace",
            Self::Boxd => "/home/boxd/workspace",
            Self::Boat | Self::E2b => "/home/user/workspace",
            Self::Daytona => "/home/daytona/workspace",
            Self::FlySprites => "/home/sprite/workspace",
        }
    }

    /// Where Helmroom keeps attached skills and run files inside a guest of this kind.
    #[must_use]
    pub const fn default_guest_state_dir(self) -> &'static str {
        match self {
            Self::Local | Self::Rackbay | Self::CustomCli => "/var/lib/helmroom",
            Self::Boxd => "/home/boxd/.helmroom",
            Self::Boat | Self::E2b => "/home/user/.helmroom",
            Self::Daytona => "/home/daytona/.helmroom",
            Self::FlySprites => "/home/sprite/.helmroom",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxTopology {
    /// The Captain and every crewmate share one VM and one workspace.
    #[default]
    SharedCaptain,
    /// Each crewmate gets its own VM, forked from its parent's VM where the provider can fork.
    IsolatedPerAgent,
}

impl SandboxTopology {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SharedCaptain => "shared_captain",
            Self::IsolatedPerAgent => "isolated_per_agent",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "shared_captain" | "shared" => Ok(Self::SharedCaptain),
            "isolated_per_agent" | "isolated" => Ok(Self::IsolatedPerAgent),
            _ => Err(invalid(
                format!("Unknown sandbox topology: {raw}"),
                "Use one of: shared_captain, isolated_per_agent.",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Starting,
    Running,
    Paused,
    Hibernated,
    Stopped,
    Destroying,
    Destroyed,
    Failed,
}

impl SandboxState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Hibernated => "hibernated",
            Self::Stopped => "stopped",
            Self::Destroying => "destroying",
            Self::Destroyed => "destroyed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, CaptainError> {
        match raw {
            "starting" => Ok(Self::Starting),
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "hibernated" => Ok(Self::Hibernated),
            "stopped" => Ok(Self::Stopped),
            "destroying" => Ok(Self::Destroying),
            "destroyed" => Ok(Self::Destroyed),
            "failed" => Ok(Self::Failed),
            _ => Err(invalid(
                format!("Unknown sandbox state: {raw}"),
                "Use one of: starting, running, paused, hibernated, stopped, destroying, destroyed, failed.",
            )),
        }
    }

    /// A VM in this state must be woken before it can run a command.
    #[must_use]
    pub const fn needs_wake(self) -> bool {
        matches!(self, Self::Paused | Self::Hibernated | Self::Stopped)
    }

    /// A VM in this state is gone, or on its way out, and cannot be used again.
    #[must_use]
    pub const fn is_gone(self) -> bool {
        matches!(self, Self::Destroying | Self::Destroyed)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SandboxCapabilities {
    #[serde(default)]
    pub pause_resume: bool,
    #[serde(default)]
    pub fork: bool,
    /// A snapshot can be saved. It can seed new sandboxes when it is set as a profile's image.
    #[serde(default)]
    pub snapshot: bool,
    /// A snapshot can also be put back into the sandbox it was taken from.
    #[serde(default)]
    pub snapshot_restore: bool,
    #[serde(default)]
    pub expose_port: bool,
    #[serde(default)]
    pub host_bound_secrets: bool,
    #[serde(default)]
    pub desktop_stream: bool,
}

impl SandboxCapabilities {
    pub const NONE: Self = Self {
        pause_resume: false,
        fork: false,
        snapshot: false,
        snapshot_restore: false,
        expose_port: false,
        host_bound_secrets: false,
        desktop_stream: false,
    };

    /// Whether a snapshot can be saved. A driver that reports only `snapshot_restore` can.
    #[must_use]
    pub const fn can_snapshot(&self) -> bool {
        self.snapshot || self.snapshot_restore
    }

    /// What each built-in backend can do. A `custom_cli` driver reports its own through `probe`.
    #[must_use]
    pub const fn for_kind(kind: SandboxKind) -> Self {
        match kind {
            SandboxKind::Local | SandboxKind::CustomCli => Self::NONE,
            SandboxKind::Rackbay => Self {
                pause_resume: true,
                fork: true,
                snapshot: true,
                snapshot_restore: true,
                expose_port: true,
                host_bound_secrets: false,
                desktop_stream: false,
            },
            SandboxKind::Boxd => Self {
                pause_resume: true,
                fork: true,
                snapshot: true,
                snapshot_restore: true,
                expose_port: true,
                host_bound_secrets: true,
                desktop_stream: true,
            },
            SandboxKind::Boat => Self {
                pause_resume: true,
                fork: true,
                snapshot: false,
                snapshot_restore: false,
                expose_port: true,
                host_bound_secrets: false,
                desktop_stream: true,
            },
            // why: both save snapshots that only start new sandboxes; neither puts one back into a running sandbox
            SandboxKind::E2b | SandboxKind::Daytona => Self {
                pause_resume: true,
                fork: true,
                snapshot: true,
                snapshot_restore: false,
                expose_port: true,
                host_bound_secrets: false,
                desktop_stream: false,
            },
            SandboxKind::FlySprites => Self {
                pause_resume: false,
                fork: false,
                snapshot: true,
                snapshot_restore: true,
                expose_port: true,
                host_bound_secrets: false,
                desktop_stream: false,
            },
        }
    }
}

/// A sandbox backend an administrator configured. The credential itself never leaves the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxProfile {
    pub id: SandboxProfileId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub kind: SandboxKind,
    pub has_secret: bool,
    #[serde(default)]
    pub endpoint_url: String,
    #[serde(default)]
    pub auth_env_var: String,
    #[serde(default)]
    pub cli_command: String,
    #[serde(default)]
    pub default_image: String,
    #[serde(default)]
    pub default_vcpu: Option<u32>,
    #[serde(default)]
    pub default_memory_mib: Option<u64>,
    #[serde(default)]
    pub default_disk_gib: Option<u64>,
    #[serde(default)]
    pub idle_pause_secs: Option<u64>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub topology: SandboxTopology,
    #[serde(default)]
    pub network_isolated: bool,
    /// The address agents inside a VM use to reach this Helmroom daemon, as their `HELMROOM_URL`.
    #[serde(default)]
    pub callback_url: String,
    #[serde(default)]
    pub extra_config_json: String,
    pub enabled: bool,
    pub is_default: bool,
    pub capabilities: SandboxCapabilities,
    #[serde(default)]
    pub last_probe_ok: Option<bool>,
    #[serde(default)]
    pub last_probe_detail: String,
    #[serde(default)]
    pub last_probed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl SandboxProfile {
    /// The API address to call: the profile's own, or the provider's public one.
    #[must_use]
    pub fn effective_endpoint_url(&self) -> Option<&str> {
        let own = self.endpoint_url.trim();
        if own.is_empty() {
            self.kind.default_endpoint_url()
        } else {
            Some(own)
        }
    }

    /// The environment variable that names this profile's credential.
    #[must_use]
    pub fn effective_auth_env_var(&self) -> &str {
        let own = self.auth_env_var.trim();
        if own.is_empty() {
            self.kind.default_auth_env_var()
        } else {
            own
        }
    }

    /// One string setting from `extra_config_json`, if it is set and not blank.
    #[must_use]
    pub fn extra_config_str(&self, key: &str) -> Option<String> {
        let parsed: serde_json::Value = serde_json::from_str(self.extra_config_json.trim()).ok()?;
        let value = parsed.get(key)?.as_str()?.trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    #[must_use]
    pub fn guest_workspace_dir(&self) -> String {
        self.extra_config_str("workspace_dir")
            .filter(|dir| validate_guest_path(dir).is_ok())
            .unwrap_or_else(|| self.kind.default_guest_workspace_dir().to_string())
    }

    #[must_use]
    pub fn guest_state_dir(&self) -> String {
        self.extra_config_str("state_dir")
            .filter(|dir| validate_guest_path(dir).is_ok())
            .unwrap_or_else(|| self.kind.default_guest_state_dir().to_string())
    }

    /// The home folder of the guest user, when the profile names one instead of asking the VM.
    #[must_use]
    pub fn guest_home_dir(&self) -> Option<String> {
        self.extra_config_str(SANDBOX_GUEST_HOME_DIR_KEY)
            .filter(|dir| validate_guest_home_dir(dir).is_ok())
    }

    /// This profile's CLI login sync settings. Off unless `extra_config_json` turns it on.
    #[must_use]
    pub fn cli_login_sync(&self) -> SandboxCliLoginSync {
        SandboxCliLoginSync::from_extra_config(&self.extra_config_json)
    }

    /// True when the operator turned CLI login sync on for this profile.
    #[must_use]
    pub fn sync_cli_logins_enabled(&self) -> bool {
        self.cli_login_sync().sync_cli_logins
    }

    /// True when this profile copies the local CLI login of `provider` into its VMs.
    #[must_use]
    pub fn sync_cli_login_allowed(&self, provider: ProviderPlan) -> bool {
        self.cli_login_sync().allows(provider)
    }
}

/// A profile's CLI login sync settings, as `extra_config_json` holds them.
///
/// Off by default. A setting that cannot be read in full turns the sync off; it is never read as a wider one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SandboxCliLoginSync {
    /// `sync_cli_logins`: copy the local CLI login of an agent's account into the VMs of this profile.
    pub sync_cli_logins: bool,
    /// `sync_cli_providers`: the providers to copy for. Empty means every one in [`SANDBOX_CLI_LOGIN_PROVIDERS`].
    pub sync_cli_providers: Vec<ProviderPlan>,
}

impl SandboxCliLoginSync {
    /// The provider a `sync_cli_providers` entry names. Only the exact ids count.
    #[must_use]
    pub fn provider_for(raw: &str) -> Option<ProviderPlan> {
        SANDBOX_CLI_LOGIN_PROVIDERS
            .into_iter()
            .find(|provider| provider.id() == raw)
    }

    /// Reads the settings out of a profile's `extra_config_json`.
    #[must_use]
    pub fn from_extra_config(raw: &str) -> Self {
        let off = Self::default();
        let Ok(serde_json::Value::Object(settings)) =
            serde_json::from_str::<serde_json::Value>(raw.trim())
        else {
            return off;
        };
        // why: only the JSON value `true` opts in, so a typo such as "true" or 1 never starts copying credentials
        if settings.get(SANDBOX_SYNC_CLI_LOGINS_KEY) != Some(&serde_json::Value::Bool(true)) {
            return off;
        }
        let mut providers = Vec::new();
        match settings.get(SANDBOX_SYNC_CLI_PROVIDERS_KEY) {
            None => {}
            Some(serde_json::Value::Array(entries)) => {
                for entry in entries {
                    // why: a list with an entry that cannot be read must not be taken for a shorter list, nor for "every provider"
                    let Some(provider) = entry.as_str().and_then(Self::provider_for) else {
                        return off;
                    };
                    if !providers.contains(&provider) {
                        providers.push(provider);
                    }
                }
            }
            Some(_) => return off,
        }
        Self {
            sync_cli_logins: true,
            sync_cli_providers: providers,
        }
    }

    /// True when these settings copy the local CLI login of `provider`.
    #[must_use]
    pub fn allows(&self, provider: ProviderPlan) -> bool {
        self.sync_cli_logins
            && SANDBOX_CLI_LOGIN_PROVIDERS.contains(&provider)
            && (self.sync_cli_providers.is_empty() || self.sync_cli_providers.contains(&provider))
    }

    /// Writes these settings into a profile's `extra_config_json` and leaves every other key as it was.
    ///
    /// Off removes both keys, so a profile that never used the sync keeps the text it had.
    pub fn write_into(&self, raw: &str) -> Result<String, CaptainError> {
        let trimmed = raw.trim();
        let mut settings = if trimmed.is_empty() {
            serde_json::Map::new()
        } else {
            match serde_json::from_str::<serde_json::Value>(trimmed) {
                Ok(serde_json::Value::Object(settings)) => settings,
                _ => {
                    return Err(invalid(
                        "extra_config_json must be a JSON object before a setting can be changed in it.",
                        "Fix the profile's extra settings first, then change CLI login sync.",
                    ));
                }
            }
        };
        settings.remove(SANDBOX_SYNC_CLI_LOGINS_KEY);
        settings.remove(SANDBOX_SYNC_CLI_PROVIDERS_KEY);
        if self.sync_cli_logins {
            settings.insert(
                SANDBOX_SYNC_CLI_LOGINS_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
            let mut providers: Vec<ProviderPlan> = Vec::new();
            for provider in &self.sync_cli_providers {
                if SANDBOX_CLI_LOGIN_PROVIDERS.contains(provider) && !providers.contains(provider) {
                    providers.push(*provider);
                }
            }
            if !providers.is_empty() {
                settings.insert(
                    SANDBOX_SYNC_CLI_PROVIDERS_KEY.to_string(),
                    serde_json::Value::Array(
                        providers
                            .into_iter()
                            .map(|provider| serde_json::Value::String(provider.id().to_string()))
                            .collect(),
                    ),
                );
            }
        }
        if settings.is_empty() {
            return Ok(String::new());
        }
        Ok(serde_json::Value::Object(settings).to_string())
    }
}

/// One VM that Helmroom started for a Captain or a crewmate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxInstance {
    pub id: SandboxInstanceId,
    pub workspace_id: WorkspaceId,
    pub profile_id: SandboxProfileId,
    pub mission_id: MissionId,
    #[serde(default)]
    pub worker_id: Option<WorkerId>,
    pub provider_kind: SandboxKind,
    pub provider_vm_id: String,
    pub provider_vm_name: String,
    pub state: SandboxState,
    #[serde(default)]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub vcpu: Option<u32>,
    #[serde(default)]
    pub memory_mib: Option<u64>,
    #[serde(default)]
    pub disk_gib: Option<u64>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_active_at: Option<Timestamp>,
    /// The sandbox this one was copied from, when it began as a fork.
    #[serde(default)]
    pub forked_from: Option<SandboxInstanceId>,
    /// True for a copy made on request that no agent runs in. It can be inspected, exposed and destroyed, and is removed with its Captain.
    #[serde(default)]
    pub detached: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CreateSandboxProfileRequest {
    pub name: String,
    pub kind: SandboxKind,
    #[serde(default)]
    pub endpoint_url: String,
    #[serde(default)]
    pub auth_env_var: String,
    #[serde(default)]
    pub cli_command: String,
    /// Write-only. Stored encrypted and never returned.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_value: String,
    #[serde(default)]
    pub default_image: String,
    #[serde(default)]
    pub default_vcpu: Option<u32>,
    #[serde(default)]
    pub default_memory_mib: Option<u64>,
    #[serde(default)]
    pub default_disk_gib: Option<u64>,
    #[serde(default)]
    pub idle_pause_secs: Option<u64>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub topology: SandboxTopology,
    #[serde(default)]
    pub network_isolated: bool,
    #[serde(default)]
    pub callback_url: String,
    #[serde(default)]
    pub extra_config_json: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub is_default: bool,
    /// True reaches the provider first and saves the profile only when that worked, with the result stored on it.
    // why: left out of the JSON when false, so a request without it is byte for byte what it was before the field existed
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub verify_on_create: bool,
}

impl std::fmt::Debug for CreateSandboxProfileRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateSandboxProfileRequest")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("endpoint_url", &self.endpoint_url)
            .field("has_secret", &!self.secret_value.is_empty())
            .field("verify_on_create", &self.verify_on_create)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct UpdateSandboxProfileRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_command: Option<String>,
    /// Write-only. `Some("")` removes the stored credential; `None` keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_image: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub default_vcpu: Option<Option<u32>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub default_memory_mib: Option<Option<u64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub default_disk_gib: Option<Option<u64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub idle_pause_secs: Option<Option<u64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub ttl_secs: Option<Option<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topology: Option<SandboxTopology>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_isolated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_config_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default: Option<bool>,
}

impl std::fmt::Debug for UpdateSandboxProfileRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateSandboxProfileRequest")
            .field("name", &self.name)
            .field("endpoint_url", &self.endpoint_url)
            .field("changes_secret", &self.secret_value.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSandboxProfilesResponse {
    pub profiles: Vec<SandboxProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteSandboxProfileResponse {
    pub deleted: bool,
    pub id: SandboxProfileId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxProbeResponse {
    pub profile_id: SandboxProfileId,
    pub kind: SandboxKind,
    pub ok: bool,
    pub detail: String,
    #[serde(default)]
    pub version: Option<String>,
    pub capabilities: SandboxCapabilities,
    pub probed_at: Timestamp,
}

/// Checks a backend with settings that are not saved yet: a new profile before it is created, or an edit before it is stored.
#[derive(Clone, Serialize, Deserialize)]
pub struct ProbeSandboxPreviewRequest {
    pub kind: SandboxKind,
    #[serde(default)]
    pub endpoint_url: String,
    /// Write-only. Used for this one check and never stored.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_value: String,
    #[serde(default)]
    pub auth_env_var: String,
    #[serde(default)]
    pub cli_command: String,
    #[serde(default)]
    pub extra_config_json: String,
    /// The saved profile being edited. Its stored credential is used when none is typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_profile_id: Option<SandboxProfileId>,
    /// True leaves the stored credential of `existing_profile_id` out, as saving with it cleared would.
    #[serde(default)]
    pub clear_secret: bool,
}

impl std::fmt::Debug for ProbeSandboxPreviewRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeSandboxPreviewRequest")
            .field("kind", &self.kind)
            .field("endpoint_url", &self.endpoint_url)
            .field("has_secret", &!self.secret_value.is_empty())
            .field("existing_profile_id", &self.existing_profile_id)
            .field("clear_secret", &self.clear_secret)
            .finish_non_exhaustive()
    }
}

/// What a check with unsaved settings found. Nothing about it is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxProbePreviewResponse {
    pub kind: SandboxKind,
    pub ok: bool,
    pub detail: String,
    #[serde(default)]
    pub version: Option<String>,
    /// Fixed per kind; for `custom_cli`, what the driver reported in this check.
    pub capabilities: SandboxCapabilities,
}

/// What the daemon can tell about one backend before a profile for it exists.
///
/// Presence only: no value of any environment variable is ever part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxProviderDetection {
    pub kind: SandboxKind,
    /// The environment variable that conventionally carries this backend's credential.
    pub auth_env_var: String,
    /// True when that variable is set, and not blank, in the daemon's environment.
    pub auth_env_present: bool,
    /// The provider's own program that was looked for on the daemon's `PATH`, when it has one.
    #[serde(default)]
    pub cli_binary: Option<String>,
    #[serde(default)]
    pub cli_installed: bool,
    /// `custom_cli` only: the driver programs found on the daemon's `PATH`, by file name.
    #[serde(default)]
    pub discovered_clis: Vec<String>,
    /// A few words a console can show as it is, such as `BOAT_API_KEY detected in daemon env`; empty when nothing was found.
    #[serde(default)]
    pub ready_hint: String,
}

/// Where a provider's local CLI login stands for being copied into a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxCliLoginState {
    /// A login file was found and passed every check, so it can be copied.
    Syncable,
    /// The connected accounts already carry a token into a VM, so no file is copied for them.
    TokenForwarded,
    /// The login lives in a local daemon, not in a file that could be copied.
    LocalDaemonOnly,
    /// A login file was found, but a safety check refuses it.
    Blocked,
    /// Where the account's CLI keeps its login is only decided when it runs, so the file cannot be told from here.
    Unresolved,
    /// No login file was found.
    #[default]
    NotFound,
}

/// Where the local CLI login of one connected account stands.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SandboxCliLoginAccount {
    pub account_id: String,
    #[serde(default)]
    pub state: SandboxCliLoginState,
    /// Why this account's login is not copied. Empty when it can be, and when its token already works in a VM.
    #[serde(default)]
    pub reason: String,
    /// What someone can do about it. Empty when `reason` is.
    #[serde(default)]
    pub fix: String,
}

/// Whether one provider's local CLI login can be copied into a VM.
///
/// Status only: no credential, no file content and no path is ever part of it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SandboxCliLoginStatus {
    /// True when a login file for this provider was found on the Helmroom host.
    pub available: bool,
    /// True when that file can be copied into a VM as it is. With several accounts, true when the login of at least one can.
    pub syncable: bool,
    #[serde(default)]
    pub state: SandboxCliLoginState,
    /// Why nothing can be copied, in words a console can show as they are. Empty when `syncable`.
    #[serde(default)]
    pub reason: String,
    /// What someone can do about it, in the same kind of words. Empty when nothing needs doing.
    #[serde(default)]
    pub fix: String,
    /// The same for each connected account of the provider. Empty when none is connected, in which case the provider is judged by where its CLI keeps a login by default.
    // why: the daemon picks an account when a turn starts, so a console can only say how many of a provider's accounts will sign in inside a VM when it hears about each
    #[serde(default)]
    pub accounts: Vec<SandboxCliLoginAccount>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxDetectResponse {
    pub providers: Vec<SandboxProviderDetection>,
    /// The local CLI login of each provider in [`SANDBOX_CLI_LOGIN_PROVIDERS`], as the caller's connected accounts use it.
    #[serde(default)]
    pub cli_logins: BTreeMap<ProviderPlan, SandboxCliLoginStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSandboxInstancesResponse {
    pub instances: Vec<SandboxInstance>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ForkSandboxRequest {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnapshotSandboxRequest {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxSnapshotResponse {
    pub instance_id: SandboxInstanceId,
    pub snapshot_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreSandboxRequest {
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExposeSandboxPortRequest {
    pub port: u16,
    #[serde(default)]
    pub public: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxExposedPortResponse {
    pub instance_id: SandboxInstanceId,
    pub port: u16,
    pub url: String,
    pub public: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DestroySandboxResponse {
    pub destroyed: bool,
    pub id: SandboxInstanceId,
}

/// What a console needs to know about one backend to draw its form and its feature list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxKindInfo {
    pub kind: SandboxKind,
    pub display_name: String,
    /// What the backend can do. A `custom_cli` profile reports its own after a probe.
    pub capabilities: SandboxCapabilities,
    /// True when the backend is driven through a program on the Helmroom host instead of an HTTP API.
    pub uses_cli: bool,
    #[serde(default)]
    pub default_endpoint_url: Option<String>,
    pub default_auth_env_var: String,
    pub default_workspace_dir: String,
}

impl SandboxKindInfo {
    #[must_use]
    pub fn for_kind(kind: SandboxKind) -> Self {
        Self {
            kind,
            display_name: kind.display_name().to_string(),
            capabilities: SandboxCapabilities::for_kind(kind),
            uses_cli: kind.uses_cli(),
            default_endpoint_url: kind.default_endpoint_url().map(str::to_string),
            default_auth_env_var: kind.default_auth_env_var().to_string(),
            default_workspace_dir: kind.default_guest_workspace_dir().to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSandboxKindsResponse {
    pub kinds: Vec<SandboxKindInfo>,
}

impl ListSandboxKindsResponse {
    #[must_use]
    pub fn all() -> Self {
        Self {
            kinds: SandboxKind::ALL
                .into_iter()
                .map(SandboxKindInfo::for_kind)
                .collect(),
        }
    }
}

/// Sets or clears the sandbox override of one crewmate.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateWorkerSandboxRequest {
    #[serde(default)]
    pub sandbox_profile_id: Option<SandboxProfileId>,
}

/// Picks the profile that applies to an agent: its own override, then its Captain's, then its project's.
///
/// `None` means the agent runs on the Helmroom host.
#[must_use]
pub fn resolve_sandbox_profile_id<'a>(
    worker_override: Option<&'a SandboxProfileId>,
    mission_override: Option<&'a SandboxProfileId>,
    project_default: Option<&'a SandboxProfileId>,
) -> Option<&'a SandboxProfileId> {
    worker_override.or(mission_override).or(project_default)
}

pub fn validate_sandbox_profile_name(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > SANDBOX_NAME_MAX_CHARS {
        return Err(invalid(
            format!("Sandbox profile name must be 1..={SANDBOX_NAME_MAX_CHARS} characters."),
            "Pass a short name such as \"Rackbay lab\".",
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(invalid(
            "Sandbox profile name contains control characters.",
            "Use plain printable text for the name.",
        ));
    }
    Ok(trimmed.to_string())
}

fn is_blocked_endpoint_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            let link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            let mapped_blocked = v6.to_ipv4_mapped().is_some_and(|v4| {
                v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
            });
            v6.is_unspecified() || v6.is_multicast() || link_local || mapped_blocked
        }
    }
}

/// Checks an address Helmroom itself will call with a sandbox credential attached.
///
/// Only `https://` is accepted off loopback, and addresses that reach cloud metadata services are refused.
pub fn validate_sandbox_endpoint_url(raw: &str) -> Result<Url, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.len() > 512 {
        return Err(invalid(
            "Sandbox endpoint URL is longer than 512 characters.",
            "Use the provider's base API URL, such as https://rack.internal:7610.",
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| {
        invalid(
            format!("Invalid sandbox endpoint URL: {err}"),
            "Use the provider's base API URL, such as https://rack.internal:7610.",
        )
    })?;
    let host = parsed.host_str().unwrap_or("");
    if host.is_empty() {
        return Err(invalid(
            "Sandbox endpoint URL is missing a host.",
            "Use the provider's base API URL, such as https://rack.internal:7610.",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid(
            "Embedded credentials in a sandbox endpoint URL are rejected.",
            "Store the credential with the profile's secret instead of in the URL.",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(invalid(
            "A sandbox endpoint URL cannot carry a query string or fragment.",
            "Use only the scheme, host, port and base path.",
        ));
    }
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<IpAddr>()
        && is_blocked_endpoint_ip(ip)
    {
        return Err(invalid(
            format!(
                "Sandbox endpoint host '{host}' is a link-local, unspecified or multicast address."
            ),
            "Point the profile at the sandbox provider's API, not at a metadata or broadcast address.",
        ));
    }
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if is_explicit_loopback_host(host) => Ok(parsed),
        "http" => Err(CaptainError::new(
            ErrorCode::TransportInsecure,
            format!("Plain http:// is refused for sandbox endpoint host '{host}'."),
            "Use https:// for a remote sandbox provider; plain http:// is allowed only on 127.0.0.1, [::1] or localhost.",
        )),
        other => Err(invalid(
            format!("Unsupported sandbox endpoint scheme '{other}'."),
            "Use https://, or http:// on loopback.",
        )),
    }
}

/// Checks the name or id of a VM before it is put into a URL path or a command line.
pub fn validate_sandbox_vm_ref(raw: &str) -> Result<&str, CaptainError> {
    let ok = !raw.is_empty()
        && raw.len() <= SANDBOX_VM_REF_MAX_LEN
        && raw.as_bytes()[0].is_ascii_alphanumeric()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !raw.contains("..");
    if ok {
        Ok(raw)
    } else {
        Err(invalid(
            "Sandbox VM reference contains characters that are not allowed.",
            "A VM id or name may hold only ASCII letters, digits, '.', '_' and '-', and must start with a letter or digit.",
        ))
    }
}

/// Checks an absolute path inside a guest before it is sent to a provider.
pub fn validate_guest_path(raw: &str) -> Result<&str, CaptainError> {
    if raw.is_empty() || raw.len() > SANDBOX_GUEST_PATH_MAX_LEN || !raw.starts_with('/') {
        return Err(invalid(
            "A guest path must be absolute and at most 4096 bytes.",
            "Pass a path such as /workspace/notes.md.",
        ));
    }
    if raw.chars().any(char::is_control) || raw.contains('\\') {
        return Err(invalid(
            "A guest path cannot contain control characters or backslashes.",
            "Use a plain forward-slash path.",
        ));
    }
    if raw.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "A guest path cannot contain '.' or '..' segments.",
            "Pass a normalized absolute path.",
        ));
    }
    Ok(raw)
}

/// Checks the home folder of a guest user, whether a profile names it or the VM reported it.
// why: credential files are written under it and it is passed to a guest shell as an argument, so it is held to plain path characters
pub fn validate_guest_home_dir(raw: &str) -> Result<&str, CaptainError> {
    validate_guest_path(raw)?;
    let plain = raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'));
    if !plain {
        return Err(invalid(
            "A guest home folder may hold only ASCII letters, digits, '/', '.', '_' and '-'.",
            "Pass a path such as /home/user.",
        ));
    }
    Ok(raw)
}

/// Checks a workspace-relative path reported by a guest before anything is written on the host.
pub fn validate_synced_rel_path(raw: &str) -> Result<&str, CaptainError> {
    let escape = |message: &str| {
        CaptainError::new(
            ErrorCode::WorktreeEscape,
            message.to_string(),
            "Only plain relative paths inside the shared workspace are synced.",
        )
    };
    if raw.is_empty() || raw.len() > 1024 {
        return Err(escape("A synced path must be 1..=1024 bytes."));
    }
    if raw.starts_with('/') || raw.contains('\\') || raw.chars().any(char::is_control) {
        return Err(escape(
            "A synced path cannot be absolute or contain backslashes or control characters.",
        ));
    }
    // why: Windows reads `C:name` and `name:stream` as a drive or an alternate stream, not as a file name
    if raw.contains(':') {
        return Err(escape("A synced path cannot contain ':'."));
    }
    if raw
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(escape(
            "A synced path cannot contain empty, '.' or '..' segments.",
        ));
    }
    Ok(raw)
}

const BLOCKED_AUTH_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "SHELL",
    "IFS",
    "USER",
    "PWD",
    "TMPDIR",
    "HELMROOM_TOKEN",
    "HELMROOM_URL",
    "CAPTAIN_TOKEN",
    "CAPTAIN_URL",
];

pub fn validate_sandbox_auth_env_var(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let first_ok = trimmed
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_uppercase() || b == b'_');
    let rest_ok = trimmed
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if !first_ok || !rest_ok || trimmed.len() > 64 {
        return Err(invalid(
            "auth_env_var must be an upper-case environment variable name of at most 64 characters.",
            "Use a name such as RACKBAY_TOKEN or BOXD_TOKEN.",
        ));
    }
    let blocked = BLOCKED_AUTH_ENV_VARS.contains(&trimmed)
        || trimmed.starts_with("LD_")
        || trimmed.starts_with("DYLD_");
    if blocked {
        return Err(invalid(
            format!("auth_env_var '{trimmed}' is reserved."),
            "Pick the variable the sandbox provider documents for its token.",
        ));
    }
    Ok(trimmed.to_string())
}

/// Checks the program a CLI-driven profile runs on the Helmroom host.
///
/// It must be one program name or absolute path, with no arguments and no shell syntax. A
/// `custom_cli` profile may only name a program whose file name starts with `helmroom-sandbox-`.
pub fn validate_sandbox_cli_command(kind: SandboxKind, raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return match kind {
            SandboxKind::CustomCli => Err(invalid(
                "A custom_cli profile needs cli_command.",
                "Pass the driver program, such as helmroom-sandbox-mycloud.",
            )),
            _ => Ok(String::new()),
        };
    }
    if !kind.uses_cli() {
        return Err(invalid(
            format!("cli_command does not apply to a {} profile.", kind.as_str()),
            "Leave cli_command empty for HTTP-driven sandbox kinds.",
        ));
    }
    let allowed =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '\\');
    if trimmed.len() > 512 || !trimmed.chars().all(allowed) {
        return Err(invalid(
            "cli_command must be one program name or absolute path, with no arguments, spaces or shell syntax.",
            "Pass a program such as boxd or /usr/local/bin/helmroom-sandbox-mycloud.",
        ));
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") || trimmed.starts_with('-') {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "cli_command cannot contain '..' or start with '-'.",
            "Pass a plain program name or a normalized absolute path.",
        ));
    }
    let has_separator = trimmed.contains(['/', '\\']);
    let is_absolute = trimmed.starts_with('/')
        || (trimmed.len() > 2
            && trimmed.as_bytes()[1] == b':'
            && trimmed.as_bytes()[0].is_ascii_alphabetic());
    if has_separator && !is_absolute {
        return Err(invalid(
            "cli_command must be a bare program name or an absolute path.",
            "A relative path would be resolved against the daemon's working directory.",
        ));
    }
    if !has_separator && trimmed.contains(':') {
        return Err(invalid(
            "cli_command contains ':' outside a drive prefix.",
            "Pass a plain program name or an absolute path.",
        ));
    }
    if kind == SandboxKind::CustomCli {
        let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
        let stem = file_name
            .strip_suffix(".exe")
            .or_else(|| file_name.strip_suffix(".cmd"))
            .unwrap_or(file_name);
        if !stem.starts_with(SANDBOX_CUSTOM_CLI_PREFIX)
            || stem.len() <= SANDBOX_CUSTOM_CLI_PREFIX.len()
        {
            return Err(invalid(
                format!(
                    "A custom_cli driver program must be named '{SANDBOX_CUSTOM_CLI_PREFIX}<name>'."
                ),
                "Rename the driver, for example helmroom-sandbox-mycloud.",
            ));
        }
    }
    Ok(trimmed.to_string())
}

const MAX_EXTRA_CONFIG_JSON_DEPTH: usize = 32;

enum ParsedJsonScalar {
    Str(String),
    /// `true` or `false`.
    Bool,
    /// An array, with its entries when every one of them is a string.
    List(Option<Vec<String>>),
    Other,
}

/// Strict RFC 8259 JSON object validator with explicit nesting bound.
// why: validates operator-supplied `extra_config_json` with bounded recursion depth without passing raw HTTP strings into generic deserialization
struct ExtraConfigJsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ExtraConfigJsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn parse_root_object(mut self) -> Result<Vec<(String, ParsedJsonScalar)>, &'static str> {
        self.skip_ws();
        if self.peek() != Some(b'{') {
            self.parse_value(0)?;
            self.skip_ws();
            if self.pos != self.bytes.len() {
                return Err("trailing characters after JSON value");
            }
            return Err("not a JSON object");
        }
        let entries = self.parse_object(0, true)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err("trailing characters after JSON object");
        }
        Ok(entries)
    }

    fn parse_object(
        &mut self,
        depth: usize,
        collect_top: bool,
    ) -> Result<Vec<(String, ParsedJsonScalar)>, &'static str> {
        if depth > MAX_EXTRA_CONFIG_JSON_DEPTH {
            return Err("JSON nesting exceeds maximum depth");
        }
        if self.peek() != Some(b'{') {
            return Err("expected '{'");
        }
        self.pos += 1;
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(entries);
        }
        loop {
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' after object key");
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_value(depth + 1)?;
            if collect_top {
                entries.push((key, val));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(entries);
                }
                _ => return Err("expected ',' or '}' in object"),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<Option<Vec<String>>, &'static str> {
        if depth > MAX_EXTRA_CONFIG_JSON_DEPTH {
            return Err("JSON nesting exceeds maximum depth");
        }
        self.pos += 1;
        self.skip_ws();
        let mut strings = Some(Vec::new());
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(strings);
        }
        loop {
            match (self.parse_value(depth + 1)?, strings.as_mut()) {
                (ParsedJsonScalar::Str(text), Some(found)) => found.push(text),
                _ => strings = None,
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(strings);
                }
                _ => return Err("expected ',' or ']' in array"),
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<ParsedJsonScalar, &'static str> {
        match self.peek() {
            Some(b'"') => self.parse_string().map(ParsedJsonScalar::Str),
            Some(b'{') => {
                let _ = self.parse_object(depth, false)?;
                Ok(ParsedJsonScalar::Other)
            }
            Some(b'[') => self.parse_array(depth).map(ParsedJsonScalar::List),
            Some(b't') => self.expect_literal(b"true", ParsedJsonScalar::Bool),
            Some(b'f') => self.expect_literal(b"false", ParsedJsonScalar::Bool),
            Some(b'n') => self.expect_literal(b"null", ParsedJsonScalar::Other),
            Some(b'-' | b'0'..=b'9') => {
                self.parse_number()?;
                Ok(ParsedJsonScalar::Other)
            }
            _ => Err("unexpected token in JSON"),
        }
    }

    fn expect_literal(
        &mut self,
        lit: &[u8],
        value: ParsedJsonScalar,
    ) -> Result<ParsedJsonScalar, &'static str> {
        if self.bytes.get(self.pos..self.pos.saturating_add(lit.len())) == Some(lit) {
            self.pos += lit.len();
            Ok(value)
        } else {
            Err("invalid JSON literal")
        }
    }

    fn parse_number(&mut self) -> Result<(), &'static str> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid JSON number"),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected digit after decimal point");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected digit in exponent");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok(())
    }

    fn parse_hex4(&mut self) -> Result<u16, &'static str> {
        let Some(hex) = self.src.get(self.pos..self.pos.saturating_add(4)) else {
            return Err("incomplete unicode escape");
        };
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid hex digit in unicode escape");
        }
        self.pos += 4;
        u16::from_str_radix(hex, 16).map_err(|_| "invalid unicode escape")
    }

    fn parse_string(&mut self) -> Result<String, &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected string");
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self.peek().ok_or("unterminated escape sequence")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos.saturating_add(2))
                                    != Some(b"\\u")
                                {
                                    return Err("unpaired high surrogate in unicode escape");
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate in unicode escape");
                                }
                                let combined = 0x10000
                                    + ((u32::from(code) - 0xD800) << 10)
                                    + (u32::from(low) - 0xDC00);
                                let ch = char::from_u32(combined)
                                    .ok_or("invalid unicode surrogate pair")?;
                                out.push(ch);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err("unpaired low surrogate in unicode escape");
                            } else {
                                let ch = char::from_u32(u32::from(code))
                                    .ok_or("invalid unicode scalar")?;
                                out.push(ch);
                            }
                        }
                        _ => return Err("unknown escape sequence"),
                    }
                }
                0x00..=0x1F => return Err("unescaped control character in JSON string"),
                0x20..=0x7F => {
                    out.push(char::from(b));
                    self.pos += 1;
                }
                _ => {
                    let ch = self
                        .src
                        .get(self.pos..)
                        .and_then(|s| s.chars().next())
                        .ok_or("invalid UTF-8 in JSON string")?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        Err("unterminated JSON string")
    }
}

pub fn validate_sandbox_extra_config(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > SANDBOX_EXTRA_CONFIG_MAX_BYTES {
        return Err(invalid(
            format!("extra_config_json is larger than {SANDBOX_EXTRA_CONFIG_MAX_BYTES} bytes."),
            "Keep only the driver settings the profile needs.",
        ));
    }
    let entries = ExtraConfigJsonParser::new(trimmed)
        .parse_root_object()
        .map_err(|err| {
            if err == "not a JSON object" {
                invalid(
                    "extra_config_json must be a JSON object.",
                    "Pass a JSON object such as {\"workspace_dir\":\"/workspace\"}.",
                )
            } else {
                invalid(
                    format!("extra_config_json is not valid JSON: {err}"),
                    "Pass a JSON object such as {\"workspace_dir\":\"/workspace\"}.",
                )
            }
        })?;
    for (key, value) in &entries {
        let text = match value {
            ParsedJsonScalar::Str(text) => Some(text.as_str()),
            _ => None,
        };
        if matches!(key.as_str(), "workspace_dir" | "state_dir") {
            let dir = text.ok_or_else(|| {
                invalid(
                    format!("extra_config_json.{key} must be a string."),
                    "Pass an absolute guest path.",
                )
            })?;
            validate_guest_path(dir)?;
        }
        if key == SANDBOX_GUEST_HOME_DIR_KEY {
            let dir = text.ok_or_else(|| {
                invalid(
                    format!("extra_config_json.{key} must be a string."),
                    "Pass the home folder of the VM's user, such as /home/user.",
                )
            })?;
            validate_guest_home_dir(dir)?;
        }
        if key == SANDBOX_SYNC_CLI_LOGINS_KEY && !matches!(value, ParsedJsonScalar::Bool) {
            return Err(invalid(
                format!("extra_config_json.{key} must be true or false."),
                "Pass true to copy local CLI logins into this profile's VMs, or remove the key to leave it off.",
            ));
        }
        if key == SANDBOX_SYNC_CLI_PROVIDERS_KEY {
            let known = match value {
                ParsedJsonScalar::List(Some(entries)) => entries
                    .iter()
                    .all(|entry| SandboxCliLoginSync::provider_for(entry).is_some()),
                _ => false,
            };
            if !known {
                return Err(invalid(
                    format!("extra_config_json.{key} must be a list of provider ids."),
                    "Use any of \"codex\", \"claude\", \"grok\" and \"gemini\", or remove the key to cover every provider whose login can be copied.",
                ));
            }
        }
        if key.ends_with("_url")
            && let Some(url) = text
            && !url.trim().is_empty()
        {
            validate_sandbox_endpoint_url(url)?;
        }
    }
    Ok(trimmed.to_string())
}

/// Checks the limits and addresses of a profile that is about to be saved.
#[allow(clippy::too_many_arguments)]
pub fn validate_sandbox_profile_fields(
    kind: SandboxKind,
    endpoint_url: &str,
    callback_url: &str,
    default_image: &str,
    default_vcpu: Option<u32>,
    default_memory_mib: Option<u64>,
    default_disk_gib: Option<u64>,
    idle_pause_secs: Option<u64>,
    ttl_secs: Option<u64>,
) -> Result<(), CaptainError> {
    let endpoint = endpoint_url.trim();
    if endpoint.is_empty() {
        if kind == SandboxKind::Rackbay {
            return Err(invalid(
                "A rackbay profile needs endpoint_url.",
                "Pass your Rackbay host, such as https://rack.internal:7610.",
            ));
        }
    } else if kind.is_local() {
        return Err(invalid(
            "A local profile runs on the Helmroom host and takes no endpoint_url.",
            "Leave endpoint_url empty.",
        ));
    } else {
        validate_sandbox_endpoint_url(endpoint)?;
    }
    let callback = callback_url.trim();
    if !callback.is_empty() {
        crate::security::validate_cli_url(callback)?;
    }
    if default_image.len() > 256 || default_image.chars().any(char::is_control) {
        return Err(invalid(
            "default_image must be at most 256 printable characters.",
            "Pass the provider's image, template or snapshot name.",
        ));
    }
    let check = |label: &str, value: Option<u64>, min: u64, max: u64| match value {
        Some(v) if v < min || v > max => Err(invalid(
            format!("{label} must be between {min} and {max}."),
            format!("Leave {label} unset to use the provider's default."),
        )),
        _ => Ok(()),
    };
    check("default_vcpu", default_vcpu.map(u64::from), 1, 64)?;
    check("default_memory_mib", default_memory_mib, 128, 1_048_576)?;
    check("default_disk_gib", default_disk_gib, 1, 4_096)?;
    check("idle_pause_secs", idle_pause_secs, 30, 7 * 86_400)?;
    check("ttl_secs", ttl_secs, 60, 30 * 86_400)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_need_their_prefix_and_plain_characters() {
        assert!(SandboxProfileId::parse("sbx-1a2b").is_ok());
        assert!(SandboxInstanceId::parse("sbi-1a2b").is_ok());
        for bad in ["", "sbx-", "sbi-1a2b", "sbx-../x", "sbx-a b", "1a2b"] {
            assert!(SandboxProfileId::parse(bad).is_err(), "{bad}");
        }
        let parsed: Result<SandboxProfileId, _> = serde_json::from_str("\"../etc\"");
        assert!(parsed.is_err());
    }

    #[test]
    fn kinds_round_trip_as_snake_case() {
        for kind in SandboxKind::ALL {
            let json = serde_json::to_string(&kind).unwrap_or_default();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
            assert_eq!(SandboxKind::parse(kind.as_str()).ok(), Some(kind));
        }
        assert_eq!(
            SandboxKind::parse("fly-sprites").ok(),
            Some(SandboxKind::FlySprites)
        );
        assert!(SandboxKind::parse("docker").is_err());
    }

    #[test]
    fn the_capability_matrix_is_fixed_per_kind() {
        assert_eq!(
            SandboxCapabilities::for_kind(SandboxKind::Local),
            SandboxCapabilities::NONE
        );
        assert_eq!(
            SandboxCapabilities::for_kind(SandboxKind::CustomCli),
            SandboxCapabilities::NONE
        );
        let rackbay = SandboxCapabilities::for_kind(SandboxKind::Rackbay);
        assert!(
            rackbay.pause_resume && rackbay.fork && rackbay.snapshot_restore && rackbay.expose_port
        );
        assert!(!rackbay.host_bound_secrets && !rackbay.desktop_stream);
        let boxd = SandboxCapabilities::for_kind(SandboxKind::Boxd);
        assert!(boxd.host_bound_secrets && boxd.desktop_stream);
        let sprites = SandboxCapabilities::for_kind(SandboxKind::FlySprites);
        assert!(!sprites.pause_resume && !sprites.fork && sprites.snapshot_restore);
        // A backend whose snapshots only start new sandboxes says so, and one that restores can always save.
        for kind in [SandboxKind::E2b, SandboxKind::Daytona] {
            let caps = SandboxCapabilities::for_kind(kind);
            assert!(caps.snapshot && caps.can_snapshot() && !caps.snapshot_restore);
        }
        for kind in SandboxKind::ALL {
            let caps = SandboxCapabilities::for_kind(kind);
            assert!(!caps.snapshot_restore || caps.snapshot, "{kind:?}");
        }
        let reported_by_a_custom_driver = SandboxCapabilities {
            snapshot_restore: true,
            ..SandboxCapabilities::NONE
        };
        assert!(reported_by_a_custom_driver.can_snapshot());
    }

    #[test]
    fn an_agents_own_override_wins_over_its_captains_and_its_projects() {
        let worker = SandboxProfileId::parse("sbx-worker").ok();
        let mission = SandboxProfileId::parse("sbx-mission").ok();
        let project = SandboxProfileId::parse("sbx-project").ok();
        let pick = |w: bool, m: bool, p: bool| {
            resolve_sandbox_profile_id(
                worker.as_ref().filter(|_| w),
                mission.as_ref().filter(|_| m),
                project.as_ref().filter(|_| p),
            )
            .map(SandboxProfileId::as_str)
        };
        assert_eq!(pick(true, true, true), Some("sbx-worker"));
        assert_eq!(pick(false, true, true), Some("sbx-mission"));
        assert_eq!(pick(false, false, true), Some("sbx-project"));
        assert_eq!(pick(false, false, false), None);
    }

    #[test]
    fn remote_endpoints_must_use_https() {
        assert!(validate_sandbox_endpoint_url("https://rack.internal:7610").is_ok());
        assert!(validate_sandbox_endpoint_url("http://127.0.0.1:7610").is_ok());
        assert!(validate_sandbox_endpoint_url("http://localhost:7610/base").is_ok());
        let insecure = validate_sandbox_endpoint_url("http://rack.internal:7610");
        assert_eq!(
            insecure.err().map(|e| e.code),
            Some(ErrorCode::TransportInsecure)
        );
        for bad in [
            "ftp://rack.internal",
            "file:///etc/passwd",
            "https://user:pw@rack.internal",
            "https://rack.internal/?token=1",
            "https://169.254.169.254/latest",
            "http://169.254.169.254/latest",
            "https://[fe80::1]/",
            "https://0.0.0.0/",
            "https://[::ffff:169.254.169.254]/",
            "not a url",
            "",
        ] {
            assert!(validate_sandbox_endpoint_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn vm_references_and_guest_paths_cannot_smuggle_syntax() {
        assert!(validate_sandbox_vm_ref("vm-01HZX.a_b").is_ok());
        for bad in [
            "", "-rf", "a/b", "a b", "a;b", "..", "a..b", "a\nb", "$(id)",
        ] {
            assert!(validate_sandbox_vm_ref(bad).is_err(), "{bad}");
        }
        assert!(validate_guest_path("/workspace/a b.txt").is_ok());
        for bad in [
            "",
            "workspace/a",
            "/a/../b",
            "/a/./b",
            "/a\nb",
            "/a\\b",
            "/a\0b",
        ] {
            assert!(validate_guest_path(bad).is_err(), "{bad}");
        }
        assert!(validate_synced_rel_path("src/main.rs").is_ok());
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "a\\b",
            "C:x",
            "a\nb",
        ] {
            assert!(validate_synced_rel_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_driver_program_is_one_safely_named_executable() {
        let custom = SandboxKind::CustomCli;
        assert!(validate_sandbox_cli_command(custom, "helmroom-sandbox-mycloud").is_ok());
        assert!(validate_sandbox_cli_command(custom, "/opt/bin/helmroom-sandbox-mycloud").is_ok());
        for bad in [
            "",
            "sh",
            "/bin/sh",
            "helmroom-sandbox-",
            "helmroom-sandbox-x --flag",
            "helmroom-sandbox-x;id",
            "$(id)",
            "../helmroom-sandbox-x",
            "bin/helmroom-sandbox-x",
            "/opt/../bin/helmroom-sandbox-x",
            "-helmroom-sandbox-x",
        ] {
            assert!(validate_sandbox_cli_command(custom, bad).is_err(), "{bad}");
        }
        assert_eq!(
            validate_sandbox_cli_command(SandboxKind::Boxd, "").ok(),
            Some(String::new())
        );
        assert!(validate_sandbox_cli_command(SandboxKind::Boxd, "/usr/local/bin/boxd").is_ok());
        assert!(validate_sandbox_cli_command(SandboxKind::Rackbay, "rackbay").is_err());
    }

    #[test]
    fn credential_variables_cannot_shadow_the_process_environment() {
        assert_eq!(
            validate_sandbox_auth_env_var(" BOXD_TOKEN ")
                .ok()
                .as_deref(),
            Some("BOXD_TOKEN")
        );
        assert_eq!(validate_sandbox_auth_env_var("").ok().as_deref(), Some(""));
        for bad in [
            "PATH",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "HELMROOM_TOKEN",
            "lower",
            "A B",
            "1A",
        ] {
            assert!(validate_sandbox_auth_env_var(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn extra_config_is_a_small_json_object_with_checked_addresses() {
        assert!(validate_sandbox_extra_config("").is_ok());
        assert!(validate_sandbox_extra_config("{}").is_ok());
        assert!(validate_sandbox_extra_config("{\"workspace_dir\":\"/srv/ws\"}").is_ok());
        assert!(
            validate_sandbox_extra_config(
                "{\"upload_cli\":true,\"cli_timeout_secs\":90,\"nested\":{\"a\":[1,-2.5e2,null,false,\"\\u002Fok\\uD83D\\uDE80\"]}}"
            )
            .is_ok()
        );
        assert!(validate_sandbox_extra_config("[1]").is_err());
        assert!(validate_sandbox_extra_config("{\"workspace_dir\":123}").is_err());
        assert!(validate_sandbox_extra_config("{\"workspace_dir\":\"../x\"}").is_err());
        assert!(validate_sandbox_extra_config("{\"envd_url\":\"http://10.0.0.1\"}").is_err());
        assert!(validate_sandbox_extra_config("{\"envd_url\":\"http://127.0.0.1:9\"}").is_ok());
        assert!(validate_sandbox_extra_config("{\"trailing\":1,}").is_err());
        assert!(validate_sandbox_extra_config("{}{\"extra\":1}").is_err());
        let too_deep = format!("{}{}", "{\"a\":".repeat(40), "1",) + &"}".repeat(40);
        assert!(validate_sandbox_extra_config(&too_deep).is_err());
    }

    #[test]
    fn request_debug_output_never_shows_the_credential() {
        let req = CreateSandboxProfileRequest {
            name: "Rackbay".to_string(),
            kind: SandboxKind::Rackbay,
            endpoint_url: "https://rack.internal:7610".to_string(),
            auth_env_var: String::new(),
            cli_command: String::new(),
            secret_value: "rb_tok_supersecret".to_string(),
            default_image: String::new(),
            default_vcpu: None,
            default_memory_mib: None,
            default_disk_gib: None,
            idle_pause_secs: None,
            ttl_secs: None,
            topology: SandboxTopology::SharedCaptain,
            network_isolated: false,
            callback_url: String::new(),
            extra_config_json: String::new(),
            enabled: None,
            is_default: false,
            verify_on_create: false,
        };
        assert!(!format!("{req:?}").contains("supersecret"));
        let update = UpdateSandboxProfileRequest {
            secret_value: Some("rb_tok_supersecret".to_string()),
            ..UpdateSandboxProfileRequest::default()
        };
        assert!(!format!("{update:?}").contains("supersecret"));
        let preview: ProbeSandboxPreviewRequest = serde_json::from_value(serde_json::json!({
            "kind": "boat",
            "secret_value": "boat_supersecret",
        }))
        .unwrap_or_else(|err| panic!("preview request: {err}"));
        assert!(!format!("{preview:?}").contains("supersecret"));
    }

    #[test]
    fn verify_on_create_is_off_unless_asked_for_and_absent_from_the_wire_when_off() {
        let minimal = serde_json::json!({ "name": "Rack", "kind": "rackbay" });
        let parsed: CreateSandboxProfileRequest =
            serde_json::from_value(minimal).unwrap_or_else(|err| panic!("create request: {err}"));
        assert!(!parsed.verify_on_create);
        let wire = serde_json::to_value(&parsed).unwrap_or_default();
        assert!(
            wire.get("verify_on_create").is_none(),
            "a request that does not verify serializes as it did before the field existed: {wire}"
        );

        let asked: CreateSandboxProfileRequest = serde_json::from_value(
            serde_json::json!({ "name": "Rack", "kind": "rackbay", "verify_on_create": true }),
        )
        .unwrap_or_else(|err| panic!("create request: {err}"));
        assert!(asked.verify_on_create);
        assert_eq!(
            serde_json::to_value(&asked).unwrap_or_default()["verify_on_create"],
            true
        );
    }

    #[test]
    fn a_preview_request_needs_only_its_kind() {
        let parsed: ProbeSandboxPreviewRequest =
            serde_json::from_value(serde_json::json!({ "kind": "e2b" }))
                .unwrap_or_else(|err| panic!("preview request: {err}"));
        assert_eq!(parsed.kind, SandboxKind::E2b);
        assert!(parsed.endpoint_url.is_empty() && parsed.secret_value.is_empty());
        assert!(parsed.auth_env_var.is_empty() && parsed.cli_command.is_empty());
        assert!(parsed.extra_config_json.is_empty());
        assert!(parsed.existing_profile_id.is_none() && !parsed.clear_secret);
        // An id that is not a profile id is refused while the body is read, before anything is looked up.
        let bad: Result<ProbeSandboxPreviewRequest, _> = serde_json::from_value(
            serde_json::json!({ "kind": "e2b", "existing_profile_id": "../etc" }),
        );
        assert!(bad.is_err());
    }

    fn profile_with_extra(extra_config_json: &str) -> SandboxProfile {
        serde_json::from_value(serde_json::json!({
            "id": "sbx-0123456789ab",
            "workspace_id": "default",
            "name": "Rack",
            "kind": "rackbay",
            "has_secret": true,
            "extra_config_json": extra_config_json,
            "enabled": true,
            "is_default": false,
            "capabilities": SandboxCapabilities::for_kind(SandboxKind::Rackbay),
            "created_at": 1,
            "updated_at": 1
        }))
        .unwrap_or_else(|err| panic!("profile fixture: {err}"))
    }

    #[test]
    fn cli_login_sync_is_off_until_a_profile_opts_in() {
        for extra in [
            "",
            "{}",
            "{\"workspace_dir\":\"/srv/ws\"}",
            "not json",
            "[true]",
        ] {
            let profile = profile_with_extra(extra);
            assert!(!profile.sync_cli_logins_enabled(), "{extra}");
            assert_eq!(profile.cli_login_sync(), SandboxCliLoginSync::default());
            for provider in ProviderPlan::ALL {
                assert!(
                    !profile.sync_cli_login_allowed(provider),
                    "{extra} {provider:?}"
                );
            }
        }

        let every = profile_with_extra("{\"sync_cli_logins\":true}");
        assert!(every.sync_cli_logins_enabled());
        assert!(every.cli_login_sync().sync_cli_providers.is_empty());
        for provider in SANDBOX_CLI_LOGIN_PROVIDERS {
            assert!(every.sync_cli_login_allowed(provider), "{provider:?}");
        }
        // A provider whose login is not a file that can be copied is never covered, whatever the profile says.
        for provider in [
            ProviderPlan::OpenCode,
            ProviderPlan::OpenCodeGo,
            ProviderPlan::OpenRouter,
        ] {
            assert!(!every.sync_cli_login_allowed(provider), "{provider:?}");
        }

        let some = profile_with_extra(
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"codex\",\"claude\",\"codex\"]}",
        );
        assert_eq!(
            some.cli_login_sync().sync_cli_providers,
            vec![ProviderPlan::Codex, ProviderPlan::Claude]
        );
        assert!(some.sync_cli_login_allowed(ProviderPlan::Codex));
        assert!(some.sync_cli_login_allowed(ProviderPlan::Claude));
        assert!(!some.sync_cli_login_allowed(ProviderPlan::Grok));
        assert!(!some.sync_cli_login_allowed(ProviderPlan::Gemini));

        // A list of providers alone copies nothing: the switch is what opts in.
        let list_only = profile_with_extra("{\"sync_cli_providers\":[\"codex\"]}");
        assert!(!list_only.sync_cli_login_allowed(ProviderPlan::Codex));
    }

    #[test]
    fn cli_login_sync_settings_that_cannot_be_read_turn_it_off() {
        for extra in [
            "{\"sync_cli_logins\":\"true\"}",
            "{\"sync_cli_logins\":1}",
            "{\"sync_cli_logins\":null}",
            "{\"sync_cli_logins\":false,\"sync_cli_providers\":[\"codex\"]}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":\"codex\"}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":null}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"codex\",7]}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"opencode\"]}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"codex\",\"everything\"]}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"Codex\"]}",
        ] {
            let profile = profile_with_extra(extra);
            assert!(!profile.sync_cli_logins_enabled(), "{extra}");
            for provider in ProviderPlan::ALL {
                assert!(
                    !profile.sync_cli_login_allowed(provider),
                    "{extra} {provider:?}"
                );
            }
        }
    }

    #[test]
    fn cli_login_sync_edits_keep_every_other_setting() {
        let on = SandboxCliLoginSync {
            sync_cli_logins: true,
            sync_cli_providers: Vec::new(),
        };
        assert_eq!(
            on.write_into("").unwrap_or_default(),
            "{\"sync_cli_logins\":true}"
        );

        let before = "{\"workspace_dir\":\"/srv/ws\",\"upload_cli\":true,\"mine\":{\"a\":[1,2]}}";
        let subset = SandboxCliLoginSync {
            sync_cli_logins: true,
            sync_cli_providers: vec![
                ProviderPlan::Grok,
                ProviderPlan::Codex,
                ProviderPlan::Grok,
                ProviderPlan::OpenRouter,
            ],
        };
        let written = subset.write_into(before).unwrap_or_default();
        let parsed: serde_json::Value = serde_json::from_str(&written).unwrap_or_default();
        assert_eq!(parsed["workspace_dir"], "/srv/ws");
        assert_eq!(parsed["upload_cli"], true);
        assert_eq!(parsed["mine"], serde_json::json!({ "a": [1, 2] }));
        assert_eq!(parsed["sync_cli_logins"], true);
        assert_eq!(
            parsed["sync_cli_providers"],
            serde_json::json!(["grok", "codex"])
        );
        assert!(validate_sandbox_extra_config(&written).is_ok(), "{written}");
        assert_eq!(
            SandboxCliLoginSync::from_extra_config(&written).sync_cli_providers,
            vec![ProviderPlan::Grok, ProviderPlan::Codex]
        );

        // Turning it off removes both keys and nothing else.
        let off = SandboxCliLoginSync::default()
            .write_into(&written)
            .unwrap_or_default();
        let parsed_off: serde_json::Value = serde_json::from_str(&off).unwrap_or_default();
        let parsed_before: serde_json::Value = serde_json::from_str(before).unwrap_or_default();
        assert_eq!(parsed_off, parsed_before);
        assert_eq!(
            SandboxCliLoginSync::default()
                .write_into("{\"sync_cli_logins\":true}")
                .unwrap_or_else(|err| panic!("off: {}", err.message)),
            ""
        );

        // Settings that are not a JSON object are never overwritten.
        assert!(on.write_into("[1]").is_err());
        assert!(on.write_into("{broken").is_err());
    }

    #[test]
    fn cli_login_sync_settings_are_checked_before_a_profile_is_saved() {
        for good in [
            "{\"sync_cli_logins\":true}",
            "{\"sync_cli_logins\":false}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[]}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"codex\",\"claude\",\"grok\",\"gemini\"]}",
            "{\"guest_home_dir\":\"/home/user\"}",
            "{\"guest_home_dir\":\"/root\",\"sync_cli_logins\":true}",
        ] {
            assert!(validate_sandbox_extra_config(good).is_ok(), "{good}");
        }
        for bad in [
            "{\"sync_cli_logins\":\"true\"}",
            "{\"sync_cli_logins\":1}",
            "{\"sync_cli_logins\":null}",
            "{\"sync_cli_logins\":[true]}",
            "{\"sync_cli_providers\":\"codex\"}",
            "{\"sync_cli_providers\":[\"codex\",3]}",
            "{\"sync_cli_providers\":[\"opencode\"]}",
            "{\"sync_cli_providers\":[[\"codex\"]]}",
            "{\"sync_cli_providers\":{\"codex\":true}}",
            "{\"guest_home_dir\":7}",
            "{\"guest_home_dir\":\"home/user\"}",
            "{\"guest_home_dir\":\"/home/../root\"}",
            "{\"guest_home_dir\":\"/home/user name\"}",
            "{\"guest_home_dir\":\"/home/$USER\"}",
            "{\"guest_home_dir\":\"/home/user;id\"}",
        ] {
            assert!(validate_sandbox_extra_config(bad).is_err(), "{bad}");
        }
        // The last of two equal keys is the one that is read, and both are checked.
        assert!(
            validate_sandbox_extra_config("{\"sync_cli_logins\":\"yes\",\"sync_cli_logins\":true}")
                .is_err()
        );
    }

    #[test]
    fn a_guest_home_folder_is_a_plain_absolute_path() {
        for good in ["/root", "/home/user", "/home/dev.user_1-a", "/"] {
            assert!(validate_guest_home_dir(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "home/user",
            "~",
            "/home/user name",
            "/home/user\n",
            "/home/$HOME",
            "/home/`id`",
            "/home/user'",
            "/home/user\"",
            "/home/./user",
            "/home/../root",
            "/home/us\\er",
            "/home/us*er",
            "/home/\u{00e9}",
        ] {
            assert!(validate_guest_home_dir(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            profile_with_extra("{\"guest_home_dir\":\"/home/user\"}").guest_home_dir(),
            Some("/home/user".to_string())
        );
        assert_eq!(
            profile_with_extra("{\"guest_home_dir\":\"/home/user name\"}").guest_home_dir(),
            None
        );
        assert_eq!(profile_with_extra("").guest_home_dir(), None);
    }

    #[test]
    fn a_detect_response_reports_cli_logins_as_status_only() {
        // A response from a daemon that predates the field still reads.
        let old: SandboxDetectResponse =
            serde_json::from_value(serde_json::json!({ "providers": [] }))
                .unwrap_or_else(|err| panic!("old detect response: {err}"));
        assert!(old.cli_logins.is_empty());

        let mut cli_logins = BTreeMap::new();
        cli_logins.insert(
            ProviderPlan::Codex,
            SandboxCliLoginStatus {
                available: true,
                syncable: true,
                state: SandboxCliLoginState::Syncable,
                reason: String::new(),
                fix: String::new(),
                accounts: vec![
                    SandboxCliLoginAccount {
                        account_id: "acc-0a1b2c3d".to_string(),
                        state: SandboxCliLoginState::Syncable,
                        reason: String::new(),
                        fix: String::new(),
                    },
                    SandboxCliLoginAccount {
                        account_id: "acc-4e5f6a7b".to_string(),
                        state: SandboxCliLoginState::Unresolved,
                        reason: "Decided when it runs.".to_string(),
                        fix: "Name its folder.".to_string(),
                    },
                ],
            },
        );
        cli_logins.insert(
            ProviderPlan::Gemini,
            SandboxCliLoginStatus {
                available: false,
                syncable: false,
                state: SandboxCliLoginState::LocalDaemonOnly,
                reason: "Runs on this machine only.".to_string(),
                fix: "Run it here.".to_string(),
                accounts: Vec::new(),
            },
        );
        let response = SandboxDetectResponse {
            providers: Vec::new(),
            cli_logins,
        };
        let wire = serde_json::to_value(&response).unwrap_or_default();
        assert_eq!(
            wire["cli_logins"]["codex"],
            serde_json::json!({
                "available": true,
                "syncable": true,
                "state": "syncable",
                "reason": "",
                "fix": "",
                "accounts": [
                    { "account_id": "acc-0a1b2c3d", "state": "syncable", "reason": "", "fix": "" },
                    {
                        "account_id": "acc-4e5f6a7b",
                        "state": "unresolved",
                        "reason": "Decided when it runs.",
                        "fix": "Name its folder.",
                    },
                ],
            })
        );
        assert_eq!(wire["cli_logins"]["gemini"]["fix"], "Run it here.");
        assert_eq!(wire["cli_logins"]["gemini"]["state"], "local_daemon_only");
        assert_eq!(wire["cli_logins"]["gemini"]["available"], false);
        assert_eq!(
            wire["cli_logins"]["gemini"]["accounts"],
            serde_json::json!([])
        );
        // A status from a daemon that knows no accounts list, no state word and no advice still reads.
        let plain: SandboxCliLoginStatus = serde_json::from_value(serde_json::json!({
            "available": true,
            "syncable": true,
            "reason": "",
        }))
        .unwrap_or_else(|err| panic!("plain status: {err}"));
        assert!(plain.accounts.is_empty());
        assert!(plain.fix.is_empty());
        let back: SandboxDetectResponse =
            serde_json::from_value(wire).unwrap_or_else(|err| panic!("detect response: {err}"));
        assert_eq!(back, response);
    }

    #[test]
    fn only_boxd_and_boat_have_a_program_worth_looking_for() {
        assert_eq!(SandboxKind::Boxd.detect_cli_binary(), Some("boxd"));
        assert_eq!(SandboxKind::Boat.detect_cli_binary(), Some("boat"));
        for kind in SandboxKind::ALL {
            if !matches!(kind, SandboxKind::Boxd | SandboxKind::Boat) {
                assert_eq!(kind.detect_cli_binary(), None, "{kind:?}");
            }
        }
    }
}
