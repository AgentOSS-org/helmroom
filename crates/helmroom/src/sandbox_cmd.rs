//! `helmroom sandbox`: sandbox profiles and the VMs that Captains and crewmates run in.

use std::io::{self, BufRead, Write};

use clap::{Args, Subcommand};
use helmroom_core::clock::Timestamp;
use helmroom_core::contract::MissionDetailResponse;
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::sandbox::{
    CreateSandboxProfileRequest, DeleteSandboxProfileResponse, DestroySandboxResponse,
    ExposeSandboxPortRequest, ForkSandboxRequest, ListSandboxInstancesResponse,
    ListSandboxProfilesResponse, RestoreSandboxRequest, SANDBOX_SECRET_MAX_BYTES,
    SandboxExposedPortResponse, SandboxInstance, SandboxInstanceId, SandboxKind,
    SandboxProbeResponse, SandboxProfile, SandboxProfileId, SandboxSnapshotResponse,
    SandboxTopology, SnapshotSandboxRequest, UpdateSandboxProfileRequest,
    UpdateWorkerSandboxRequest, validate_sandbox_extra_config,
};
use helmroom_core::types::{MissionId, Worker, WorkerId};
use helmroom_core::{Mission, MissionSandboxPolicy, SandboxPoolRouting};
use reqwest::Method;

use crate::client::ApiClient;

const PROFILES_PATH: &str = "/v1/sandboxes/profiles";
const INSTANCES_PATH: &str = "/v1/sandboxes/instances";

#[derive(Debug, Subcommand)]
pub enum SandboxCmd {
    /// Inspect or replace a Captain's sandbox policy.
    Policy {
        #[command(subcommand)]
        action: SandboxPolicyCmd,
    },
    #[command(
        visible_alias = "profiles",
        about = "Manage sandbox profiles: which provider starts agent VMs and how (human administrators only)"
    )]
    Profile {
        #[command(subcommand)]
        action: SandboxProfileCmd,
    },
    #[command(about = "List the sandbox VMs started for Captains and crewmates")]
    List {
        #[arg(
            long,
            help = "Filter by Captain mission ID (defaults to $HELMROOM_MISSION_ID when set)"
        )]
        mission: Option<String>,
        #[arg(long = "crewmate", alias = "worker", help = "Filter by crewmate ID")]
        crewmate: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "mission",
            help = "List every sandbox you may see, ignoring $HELMROOM_MISSION_ID"
        )]
        all: bool,
    },
    #[command(visible_alias = "get", about = "Show one sandbox VM")]
    Show {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
    },
    #[command(about = "Pause a sandbox VM, keeping its memory and disk")]
    Pause {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
    },
    #[command(about = "Resume a paused or stopped sandbox VM")]
    Resume {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
    },
    #[command(about = "Start a copy of a sandbox VM that no agent runs in")]
    Fork {
        #[arg(help = "Sandbox instance ID (sbi-...) to copy")]
        instance_id: String,
        #[arg(long, help = "Optional name for the copy")]
        name: Option<String>,
    },
    #[command(about = "Save the current state of a sandbox VM as a snapshot")]
    Snapshot {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
        #[arg(long, help = "Optional snapshot name")]
        name: Option<String>,
    },
    #[command(about = "Return a sandbox VM to a saved snapshot")]
    Restore {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
        #[arg(long, help = "Snapshot ID printed by `helmroom sandbox snapshot`")]
        snapshot: String,
    },
    #[command(about = "Make a port of a sandbox VM reachable and print its address")]
    Expose {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..), help = "Port inside the VM (1..=65535)")]
        port: u16,
        #[arg(
            long,
            default_value_t = false,
            help = "Let anyone with the address reach the port, without a provider login"
        )]
        public: bool,
    },
    #[command(
        visible_alias = "rm",
        about = "Stop and permanently remove a sandbox VM"
    )]
    Destroy {
        #[arg(help = "Sandbox instance ID (sbi-...)")]
        instance_id: String,
    },
    #[command(about = "Set or clear the sandbox profile one crewmate runs in")]
    Assign {
        #[arg(long = "crewmate", alias = "worker", help = "Crewmate ID")]
        crewmate: String,
        #[arg(
            long,
            conflicts_with = "clear",
            required_unless_present = "clear",
            help = "Sandbox profile ID (sbx-...), or `default` for the default profile"
        )]
        profile: Option<String>,
        #[arg(
            long,
            default_value_t = false,
            conflicts_with = "profile",
            required_unless_present = "profile",
            help = "Remove the crewmate's own sandbox, so it inherits from its Captain or project"
        )]
        clear: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum SandboxPolicyCmd {
    Show {
        mission: String,
    },
    /// Replace the whole policy. Omit --max-parallel for no limit.
    Set {
        mission: String,
        #[command(flatten)]
        policy: PolicyArgs,
    },
}

#[derive(Debug, Args)]
pub struct PolicyArgs {
    #[arg(long,value_parser=["off","inherit","on"])]
    mode: String,
    #[arg(long, value_delimiter = ',', value_name = "ID,ID")]
    profiles: Vec<String>,
    #[arg(long,default_value="failover",value_parser=["failover","balance"])]
    routing: String,
    #[arg(long,default_value="captain-and-crew",value_parser=["crew-only","captain-and-crew","captain-only"])]
    scope: String,
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
    max_parallel: Option<u32>,
    #[arg(long,default_value="fail-closed",value_parser=["fail-closed","queue","local"],help="local explicitly permits turns on this machine when the pool is unavailable")]
    fallback: String,
}

impl PolicyArgs {
    fn build(&self) -> Result<MissionSandboxPolicy, CaptainError> {
        let policy = MissionSandboxPolicy {
            mode: match self.mode.as_str() {
                "on" => helmroom_core::SandboxPolicyMode::On,
                "off" => helmroom_core::SandboxPolicyMode::Off,
                _ => helmroom_core::SandboxPolicyMode::Inherit,
            },
            profile_ids: self
                .profiles
                .iter()
                .map(|id| SandboxProfileId::parse(id))
                .collect::<Result<_, _>>()?,
            routing: if self.routing == "balance" {
                SandboxPoolRouting::BalanceLoad
            } else {
                SandboxPoolRouting::FailoverOrder
            },
            scope: match self.scope.as_str() {
                "crew-only" => helmroom_core::SandboxPolicyScope::CrewOnly,
                "captain-only" => helmroom_core::SandboxPolicyScope::CaptainOnly,
                _ => helmroom_core::SandboxPolicyScope::CaptainAndCrew,
            },
            max_parallel: self.max_parallel,
            fallback: match self.fallback.as_str() {
                "local" => helmroom_core::SandboxPolicyFallback::Local,
                "queue" => helmroom_core::SandboxPolicyFallback::Queue,
                _ => helmroom_core::SandboxPolicyFallback::FailClosed,
            },
        };
        policy.validate()?;
        Ok(policy)
    }
}

#[derive(Debug, Subcommand)]
pub enum SandboxProfileCmd {
    #[command(about = "List sandbox profiles")]
    List,
    #[command(about = "Create a sandbox profile")]
    Add(Box<ProfileAddArgs>),
    #[command(
        visible_alias = "edit",
        about = "Change a sandbox profile; only the flags you pass are changed"
    )]
    Update(Box<ProfileUpdateArgs>),
    #[command(about = "Check that a profile can reach its provider with its credential")]
    Probe {
        #[arg(help = "Sandbox profile ID (sbx-...)")]
        profile_id: String,
    },
    #[command(
        visible_alias = "rm",
        alias = "delete",
        about = "Delete a sandbox profile that nothing uses any more"
    )]
    Remove {
        #[arg(help = "Sandbox profile ID (sbx-...)")]
        profile_id: String,
    },
}

// why: there is no flag that takes the credential itself, because arguments show up in `ps` and in shell history
#[derive(Debug, Args)]
pub struct ProfileAddArgs {
    #[arg(long, help = "Profile display name")]
    pub name: String,
    #[arg(
        long,
        help = "Provider (local|rackbay|boxd|boat|e2b|daytona|fly_sprites|custom_cli)"
    )]
    pub kind: String,
    #[arg(
        long,
        value_name = "URL",
        help = "Provider API address (https:// off loopback; required for rackbay)"
    )]
    pub endpoint: Option<String>,
    #[arg(
        long = "auth-env",
        value_name = "VAR",
        help = "Environment variable the daemon reads the credential from when none is stored"
    )]
    pub auth_env: Option<String>,
    #[arg(
        long = "cli-command",
        value_name = "PROGRAM",
        help = "Driver program for boxd or custom_cli (custom_cli programs are named helmroom-sandbox-<name>)"
    )]
    pub cli_command: Option<String>,
    #[arg(
        long = "secret-env",
        value_name = "VAR",
        conflicts_with = "secret_stdin",
        help = "Store the credential held in this environment variable of your shell (never printed)"
    )]
    pub secret_env: Option<String>,
    #[arg(
        long = "secret-stdin",
        default_value_t = false,
        conflicts_with = "secret_env",
        help = "Store the credential read from the first line of stdin (never printed)"
    )]
    pub secret_stdin: bool,
    #[arg(long, help = "Default VM image or template")]
    pub image: Option<String>,
    #[arg(long, help = "Default vCPU count")]
    pub vcpu: Option<u32>,
    #[arg(long = "memory-mib", help = "Default memory in MiB")]
    pub memory_mib: Option<u64>,
    #[arg(long = "disk-gib", help = "Default disk size in GiB")]
    pub disk_gib: Option<u64>,
    #[arg(
        long = "idle-pause-secs",
        help = "Pause a VM after this many idle seconds"
    )]
    pub idle_pause_secs: Option<u64>,
    #[arg(
        long = "ttl-secs",
        help = "Remove a VM this many seconds after it starts"
    )]
    pub ttl_secs: Option<u64>,
    #[arg(
        long,
        help = "Who shares a VM (shared_captain|isolated_per_agent; default shared_captain)"
    )]
    pub topology: Option<String>,
    #[arg(
        long = "network-isolated",
        default_value_t = false,
        help = "Start VMs with no outbound network"
    )]
    pub network_isolated: bool,
    #[arg(
        long = "callback-url",
        value_name = "URL",
        help = "Address agents inside a VM use to reach this daemon (their HELMROOM_URL)"
    )]
    pub callback_url: Option<String>,
    #[arg(
        long = "extra-config",
        value_name = "JSON",
        help = "Provider-specific settings as one JSON object"
    )]
    pub extra_config: Option<String>,
    #[arg(
        long,
        default_value_t = false,
        help = "Create the profile disabled, so nothing can start VMs from it yet"
    )]
    pub disabled: bool,
    #[arg(
        long = "default",
        default_value_t = false,
        help = "Make this the profile that `--sandbox default` picks"
    )]
    pub make_default: bool,
}

#[derive(Debug, Args)]
pub struct ProfileUpdateArgs {
    #[arg(help = "Sandbox profile ID (sbx-...)")]
    pub profile_id: String,
    #[arg(long, help = "New display name")]
    pub name: Option<String>,
    #[arg(
        long,
        value_name = "URL",
        help = "New provider API address (https:// off loopback)"
    )]
    pub endpoint: Option<String>,
    #[arg(
        long = "auth-env",
        value_name = "VAR",
        help = "New environment variable the daemon reads the credential from when none is stored"
    )]
    pub auth_env: Option<String>,
    #[arg(
        long = "cli-command",
        value_name = "PROGRAM",
        help = "New driver program for boxd or custom_cli"
    )]
    pub cli_command: Option<String>,
    #[arg(
        long = "secret-env",
        value_name = "VAR",
        conflicts_with_all = ["secret_stdin", "clear_secret"],
        help = "Replace the stored credential with the one in this environment variable of your shell"
    )]
    pub secret_env: Option<String>,
    #[arg(
        long = "secret-stdin",
        default_value_t = false,
        conflicts_with_all = ["secret_env", "clear_secret"],
        help = "Replace the stored credential with the first line of stdin"
    )]
    pub secret_stdin: bool,
    #[arg(
        long = "clear-secret",
        default_value_t = false,
        conflicts_with_all = ["secret_env", "secret_stdin"],
        help = "Remove the stored credential"
    )]
    pub clear_secret: bool,
    #[arg(long, help = "New default VM image or template")]
    pub image: Option<String>,
    #[arg(
        long,
        value_name = "N|none",
        help = "New default vCPU count (`none` clears it)"
    )]
    pub vcpu: Option<String>,
    #[arg(
        long = "memory-mib",
        value_name = "N|none",
        help = "New default memory in MiB (`none` clears it)"
    )]
    pub memory_mib: Option<String>,
    #[arg(
        long = "disk-gib",
        value_name = "N|none",
        help = "New default disk size in GiB (`none` clears it)"
    )]
    pub disk_gib: Option<String>,
    #[arg(
        long = "idle-pause-secs",
        value_name = "N|none",
        help = "New idle pause time in seconds (`none` clears it)"
    )]
    pub idle_pause_secs: Option<String>,
    #[arg(
        long = "ttl-secs",
        value_name = "N|none",
        help = "New VM lifetime in seconds (`none` clears it)"
    )]
    pub ttl_secs: Option<String>,
    #[arg(long, help = "Who shares a VM (shared_captain|isolated_per_agent)")]
    pub topology: Option<String>,
    #[arg(
        long = "network-isolated",
        default_value_t = false,
        conflicts_with = "no_network_isolated",
        help = "Start VMs with no outbound network"
    )]
    pub network_isolated: bool,
    #[arg(
        long = "no-network-isolated",
        default_value_t = false,
        conflicts_with = "network_isolated",
        help = "Start VMs with outbound network"
    )]
    pub no_network_isolated: bool,
    #[arg(
        long = "callback-url",
        value_name = "URL",
        help = "New address agents inside a VM use to reach this daemon"
    )]
    pub callback_url: Option<String>,
    #[arg(
        long = "extra-config",
        value_name = "JSON",
        help = "New provider-specific settings as one JSON object"
    )]
    pub extra_config: Option<String>,
    #[arg(
        long,
        default_value_t = false,
        conflicts_with = "disable",
        help = "Allow VMs to be started from the profile"
    )]
    pub enable: bool,
    #[arg(
        long,
        default_value_t = false,
        conflicts_with = "enable",
        help = "Stop new VMs from being started from the profile"
    )]
    pub disable: bool,
    #[arg(
        long = "default",
        default_value_t = false,
        conflicts_with = "no_default",
        help = "Make this the profile that `--sandbox default` picks"
    )]
    pub make_default: bool,
    #[arg(
        long = "no-default",
        default_value_t = false,
        conflicts_with = "make_default",
        help = "Stop this being the default profile"
    )]
    pub no_default: bool,
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn print_line(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn emit_json<T: serde::Serialize>(val: &T) -> Result<(), CaptainError> {
    let rendered = serde_json::to_string_pretty(val).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("JSON serialization failed: {err}"),
            "Retry command.",
        )
    })?;
    print_line(&rendered);
    Ok(())
}

/// What `--sandbox <value>` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxChoice {
    /// Whichever profile is marked as the default.
    Default,
    Profile(SandboxProfileId),
}

/// Reads a `--sandbox` value: a profile ID, or the word `default`.
pub fn parse_sandbox_choice(raw: &str) -> Result<SandboxChoice, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("default") {
        return Ok(SandboxChoice::Default);
    }
    SandboxProfileId::parse(trimmed)
        .map(SandboxChoice::Profile)
        .map_err(|_| {
            invalid(
                format!("'{trimmed}' is not a sandbox profile ID."),
                "Pass an ID such as sbx-0123...; `helmroom sandbox profile list` shows them, and `default` picks the default profile.",
            )
        })
}

/// Picks the profile marked as the default from a profile listing.
pub fn pick_default_profile(profiles: &[SandboxProfile]) -> Result<SandboxProfileId, CaptainError> {
    profiles
        .iter()
        .find(|profile| profile.is_default)
        .map(|profile| profile.id.clone())
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::NotFound,
                "No sandbox profile is marked as the default.",
                "Pass a profile ID, or mark one with `helmroom sandbox profile update <profile_id> --default`.",
            )
        })
}

/// Turns a `--sandbox` value into a profile ID, asking the daemon which profile is the default when needed.
pub async fn resolve_sandbox_flag(
    api: &ApiClient,
    raw: Option<&str>,
) -> Result<Option<SandboxProfileId>, CaptainError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match parse_sandbox_choice(raw)? {
        SandboxChoice::Profile(id) => Ok(Some(id)),
        SandboxChoice::Default => {
            let listing: ListSandboxProfilesResponse = api
                .request_json::<(), _>(Method::GET, PROFILES_PATH, None)
                .await
                .map_err(|err| {
                    if err.code == ErrorCode::Forbidden {
                        // why: only a human administrator may list profiles, so an agent cannot look the default up
                        CaptainError::new(
                            ErrorCode::Forbidden,
                            "Only a human administrator can look up the default sandbox profile.",
                            "Pass the profile ID itself, for example --sandbox sbx-0123....",
                        )
                    } else {
                        err
                    }
                })?;
            pick_default_profile(&listing.profiles).map(Some)
        }
    }
}

fn parse_profile_id(raw: &str) -> Result<SandboxProfileId, CaptainError> {
    SandboxProfileId::parse(raw.trim()).map_err(|_| {
        invalid(
            format!("'{}' is not a sandbox profile ID.", raw.trim()),
            "Profile IDs start with sbx-; `helmroom sandbox profile list` shows them.",
        )
    })
}

fn parse_instance_id(raw: &str) -> Result<SandboxInstanceId, CaptainError> {
    SandboxInstanceId::parse(raw.trim()).map_err(|_| {
        invalid(
            format!("'{}' is not a sandbox instance ID.", raw.trim()),
            "Instance IDs start with sbi-; `helmroom sandbox list` shows them.",
        )
    })
}

/// Reads the credential for a profile from the place the flags name. `None` when no flag asked for one.
///
/// The value is only ever returned to the caller; no message built here contains it.
pub fn read_secret(
    secret_env: Option<&str>,
    secret_stdin: bool,
    token_stdin: bool,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    stdin: &mut dyn BufRead,
) -> Result<Option<String>, CaptainError> {
    let raw = if let Some(name) = secret_env {
        let name = name.trim();
        if name.is_empty() || name.contains('=') {
            return Err(invalid(
                "--secret-env needs the name of an environment variable.",
                "Example: BOXD_TOKEN=... helmroom sandbox profile add ... --secret-env BOXD_TOKEN",
            ));
        }
        env_lookup(name)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                invalid(
                    format!("Environment variable {name} is not set or is empty."),
                    "Export the credential in that variable first, or pipe it in with --secret-stdin.",
                )
            })?
    } else if secret_stdin {
        if token_stdin {
            return Err(invalid(
                "--secret-stdin cannot be combined with --token-stdin; both read stdin.",
                "Pass the bearer token with --token-file or HELMROOM_TOKEN instead.",
            ));
        }
        let mut line = String::new();
        stdin.read_line(&mut line).map_err(|err| {
            invalid(
                format!("Failed reading the credential from stdin: {err}"),
                "Pipe the credential into stdin when passing --secret-stdin.",
            )
        })?;
        line
    } else {
        return Ok(None);
    };
    let secret = raw.trim().to_string();
    if secret.is_empty() {
        return Err(invalid(
            "The credential read from stdin is empty.",
            "Pipe the credential into stdin when passing --secret-stdin.",
        ));
    }
    if secret.len() > SANDBOX_SECRET_MAX_BYTES {
        return Err(invalid(
            format!("The credential is longer than {SANDBOX_SECRET_MAX_BYTES} bytes."),
            "Check that the variable or stdin holds only the provider credential.",
        ));
    }
    Ok(Some(secret))
}

fn read_secret_from_process(
    secret_env: Option<&str>,
    secret_stdin: bool,
    token_stdin: bool,
) -> Result<Option<String>, CaptainError> {
    read_secret(
        secret_env,
        secret_stdin,
        token_stdin,
        &|name| std::env::var(name).ok(),
        &mut io::stdin().lock(),
    )
}

fn checked_extra_config(raw: Option<&str>) -> Result<Option<String>, CaptainError> {
    match raw {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(Some(String::new())),
        Some(raw) => validate_sandbox_extra_config(raw).map(Some),
    }
}

/// Builds the request `helmroom sandbox profile add` sends.
pub fn build_create_request(
    args: &ProfileAddArgs,
    secret: Option<String>,
) -> Result<CreateSandboxProfileRequest, CaptainError> {
    Ok(CreateSandboxProfileRequest {
        name: args.name.clone(),
        kind: SandboxKind::parse(&args.kind)?,
        endpoint_url: args.endpoint.clone().unwrap_or_default(),
        auth_env_var: args.auth_env.clone().unwrap_or_default(),
        cli_command: args.cli_command.clone().unwrap_or_default(),
        secret_value: secret.unwrap_or_default(),
        default_image: args.image.clone().unwrap_or_default(),
        default_vcpu: args.vcpu,
        default_memory_mib: args.memory_mib,
        default_disk_gib: args.disk_gib,
        idle_pause_secs: args.idle_pause_secs,
        ttl_secs: args.ttl_secs,
        topology: args
            .topology
            .as_deref()
            .map(SandboxTopology::parse)
            .transpose()?
            .unwrap_or_default(),
        network_isolated: args.network_isolated,
        callback_url: args.callback_url.clone().unwrap_or_default(),
        extra_config_json: checked_extra_config(args.extra_config.as_deref())?.unwrap_or_default(),
        enabled: args.disabled.then_some(false),
        is_default: args.make_default,
        // why: `profile add` saves what it is given and `profile probe` checks it, as two commands; this keeps a script that adds a profile for a provider that is still down working
        verify_on_create: false,
    })
}

/// Reads `N` or `none` from a flag that sets or clears a number.
fn parse_clearable<T: std::str::FromStr>(
    flag: &str,
    raw: Option<&str>,
) -> Result<Option<Option<T>>, CaptainError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") {
        return Ok(Some(None));
    }
    trimmed.parse::<T>().map(|n| Some(Some(n))).map_err(|_| {
        invalid(
            format!("{flag} takes a whole number or `none`, not '{trimmed}'."),
            format!("Example: {flag} 4, or {flag} none to clear it."),
        )
    })
}

/// Builds the request `helmroom sandbox profile update` sends: only what the flags name.
pub fn build_update_request(
    args: &ProfileUpdateArgs,
    secret: Option<String>,
) -> Result<UpdateSandboxProfileRequest, CaptainError> {
    let secret_value = if args.clear_secret {
        Some(String::new())
    } else {
        secret
    };
    let request = UpdateSandboxProfileRequest {
        name: args.name.clone(),
        endpoint_url: args.endpoint.clone(),
        auth_env_var: args.auth_env.clone(),
        cli_command: args.cli_command.clone(),
        secret_value,
        default_image: args.image.clone(),
        default_vcpu: parse_clearable("--vcpu", args.vcpu.as_deref())?,
        default_memory_mib: parse_clearable("--memory-mib", args.memory_mib.as_deref())?,
        default_disk_gib: parse_clearable("--disk-gib", args.disk_gib.as_deref())?,
        idle_pause_secs: parse_clearable("--idle-pause-secs", args.idle_pause_secs.as_deref())?,
        ttl_secs: parse_clearable("--ttl-secs", args.ttl_secs.as_deref())?,
        topology: args
            .topology
            .as_deref()
            .map(SandboxTopology::parse)
            .transpose()?,
        network_isolated: if args.network_isolated {
            Some(true)
        } else if args.no_network_isolated {
            Some(false)
        } else {
            None
        },
        callback_url: args.callback_url.clone(),
        extra_config_json: checked_extra_config(args.extra_config.as_deref())?,
        enabled: if args.enable {
            Some(true)
        } else if args.disable {
            Some(false)
        } else {
            None
        },
        is_default: if args.make_default {
            Some(true)
        } else if args.no_default {
            Some(false)
        } else {
            None
        },
    };
    let changes_nothing = serde_json::to_value(&request)
        .ok()
        .and_then(|value| value.as_object().map(serde_json::Map::is_empty))
        .unwrap_or(false);
    if changes_nothing {
        return Err(invalid(
            "Specify at least one field to update.",
            "Run `helmroom sandbox profile update --help` for the flags.",
        ));
    }
    Ok(request)
}

/// The mission `helmroom sandbox list` filters by: the flag, else the caller's own mission.
pub fn resolve_list_mission(
    mission: Option<&str>,
    all: bool,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<MissionId>, CaptainError> {
    let from_flag = mission.map(str::trim).filter(|m| !m.is_empty());
    let raw = match from_flag {
        Some(raw) => Some(raw.to_string()),
        None if all => None,
        None => ["HELMROOM_MISSION_ID", "CAPTAIN_MISSION_ID"]
            .into_iter()
            .filter_map(env_lookup)
            .map(|value| value.trim().to_string())
            .find(|value| !value.is_empty()),
    };
    raw.as_deref().map(MissionId::parse).transpose()
}

/// The path `helmroom sandbox list` requests.
pub fn instances_list_path(mission: Option<&MissionId>, crewmate: Option<&WorkerId>) -> String {
    let mut params = Vec::new();
    if let Some(mission) = mission {
        params.push(format!("mission_id={}", mission.as_str()));
    }
    if let Some(crewmate) = crewmate {
        params.push(format!("worker_id={}", crewmate.as_str()));
    }
    if params.is_empty() {
        INSTANCES_PATH.to_string()
    } else {
        format!("{INSTANCES_PATH}?{}", params.join("&"))
    }
}

fn profile_line(profile: &SandboxProfile) -> String {
    let probe = match profile.last_probe_ok {
        Some(true) => "probe=ok",
        Some(false) => "probe=failed",
        None => "probe=never",
    };
    format!(
        "{}  {:<11} {:<8} {:<18} {:<9} {:<12} {}{}",
        profile.id.as_str(),
        profile.kind.as_str(),
        if profile.enabled {
            "enabled"
        } else {
            "disabled"
        },
        profile.topology.as_str(),
        if profile.has_secret {
            "secret"
        } else {
            "no-secret"
        },
        probe,
        profile.name,
        if profile.is_default { " (default)" } else { "" }
    )
}

fn instance_owner(instance: &SandboxInstance) -> String {
    match &instance.worker_id {
        Some(worker) => format!("{}/{}", instance.mission_id.as_str(), worker.as_str()),
        None => format!("{}/captain", instance.mission_id.as_str()),
    }
}

fn instance_line(instance: &SandboxInstance) -> String {
    let mut line = format!(
        "{}  {:<10} {:<11} {}  vm={}",
        instance.id.as_str(),
        instance.state.as_str(),
        instance.provider_kind.as_str(),
        instance_owner(instance),
        if instance.provider_vm_name.is_empty() {
            &instance.provider_vm_id
        } else {
            &instance.provider_vm_name
        }
    );
    if instance.detached {
        line.push_str("  [detached copy]");
    }
    if let Some(url) = &instance.preview_url {
        line.push_str(&format!("  {url}"));
    }
    if let Some(err) = instance.last_error.as_deref().filter(|e| !e.is_empty()) {
        line.push_str(&format!("  error=\"{err}\""));
    }
    line
}

fn print_instance(instance: &SandboxInstance) {
    let size = [
        instance.vcpu.map(|n| format!("{n} vCPU")),
        instance.memory_mib.map(|n| format!("{n} MiB memory")),
        instance.disk_gib.map(|n| format!("{n} GiB disk")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    print_line(&format!("id          : {}", instance.id.as_str()));
    print_line(&format!("state       : {}", instance.state.as_str()));
    print_line(&format!("owner       : {}", instance_owner(instance)));
    print_line(&format!("profile     : {}", instance.profile_id.as_str()));
    print_line(&format!(
        "provider    : {} (vm {} \"{}\")",
        instance.provider_kind.as_str(),
        instance.provider_vm_id,
        instance.provider_vm_name
    ));
    if !size.is_empty() {
        print_line(&format!("size        : {size}"));
    }
    if let Some(source) = &instance.forked_from {
        print_line(&format!(
            "forked_from : {}{}",
            source.as_str(),
            if instance.detached {
                " (detached copy, no agent runs in it)"
            } else {
                ""
            }
        ));
    }
    if let Some(url) = &instance.preview_url {
        print_line(&format!("preview_url : {url}"));
    }
    if let Some(err) = instance.last_error.as_deref().filter(|e| !e.is_empty()) {
        print_line(&format!("last_error  : {err}"));
    }
    if let Some(at) = instance.last_active_at {
        print_line(&format!("last_active : {}", at.to_rfc3339()));
    }
    print_line(&format!(
        "created     : {}",
        Timestamp::to_rfc3339(instance.created_at)
    ));
}

async fn handle_profile_cmd(
    api: &ApiClient,
    action: SandboxProfileCmd,
    json_mode: bool,
    token_stdin: bool,
) -> Result<(), CaptainError> {
    match action {
        SandboxProfileCmd::List => {
            let resp: ListSandboxProfilesResponse = api
                .request_json::<(), _>(Method::GET, PROFILES_PATH, None)
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else if resp.profiles.is_empty() {
                print_line(
                    "No sandbox profiles yet. Create one with `helmroom sandbox profile add --name <name> --kind <provider>`.",
                );
            } else {
                for profile in &resp.profiles {
                    print_line(&profile_line(profile));
                }
            }
            Ok(())
        }
        SandboxProfileCmd::Add(args) => {
            // why: the flags are checked before the credential is read, so a typo never consumes stdin for nothing
            build_create_request(&args, None)?;
            let secret = read_secret_from_process(
                args.secret_env.as_deref(),
                args.secret_stdin,
                token_stdin,
            )?;
            let payload = build_create_request(&args, secret)?;
            let profile: SandboxProfile = api
                .request_json(Method::POST, PROFILES_PATH, Some(&payload))
                .await?;
            if json_mode {
                emit_json(&profile)?;
            } else {
                print_line(&format!(
                    "Sandbox profile {} ({}) created [kind={}, topology={}, credential={}{}]",
                    profile.name,
                    profile.id.as_str(),
                    profile.kind.as_str(),
                    profile.topology.as_str(),
                    if profile.has_secret { "stored" } else { "none" },
                    if profile.enabled { "" } else { ", disabled" }
                ));
            }
            Ok(())
        }
        SandboxProfileCmd::Update(args) => {
            let id = parse_profile_id(&args.profile_id)?;
            let wants_secret = args.secret_env.is_some() || args.secret_stdin;
            // why: the flags are checked before the credential is read, so a typo never consumes stdin for nothing
            build_update_request(&args, wants_secret.then(String::new))?;
            let secret = read_secret_from_process(
                args.secret_env.as_deref(),
                args.secret_stdin,
                token_stdin,
            )?;
            let payload = build_update_request(&args, secret)?;
            let profile: SandboxProfile = api
                .request_json(
                    Method::PATCH,
                    &format!("{PROFILES_PATH}/{}", id.as_str()),
                    Some(&payload),
                )
                .await?;
            if json_mode {
                emit_json(&profile)?;
            } else {
                print_line(&format!(
                    "Updated sandbox profile {} ({}) [{}, credential={}{}]",
                    profile.name,
                    profile.id.as_str(),
                    if profile.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    if profile.has_secret { "stored" } else { "none" },
                    if profile.is_default { ", default" } else { "" }
                ));
            }
            Ok(())
        }
        SandboxProfileCmd::Probe { profile_id } => {
            let id = parse_profile_id(&profile_id)?;
            let resp: SandboxProbeResponse = api
                .request_json::<(), _>(
                    Method::POST,
                    &format!("{PROFILES_PATH}/{}/probe", id.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                let version = resp
                    .version
                    .as_deref()
                    .map(|v| format!(" (version {v})"))
                    .unwrap_or_default();
                print_line(&format!(
                    "Probe {}: {} [{}]{version}",
                    if resp.ok { "OK" } else { "FAILED" },
                    resp.detail,
                    resp.kind.as_str()
                ));
            }
            if resp.ok {
                Ok(())
            } else {
                // why: scripts check the exit code, so a provider that cannot be reached must not look like success
                Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    format!("Sandbox profile {} cannot reach its provider.", id.as_str()),
                    "Check the profile's endpoint and credential, then probe again.",
                ))
            }
        }
        SandboxProfileCmd::Remove { profile_id } => {
            let id = parse_profile_id(&profile_id)?;
            let resp: DeleteSandboxProfileResponse = api
                .request_json::<(), _>(
                    Method::DELETE,
                    &format!("{PROFILES_PATH}/{}", id.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!("Removed sandbox profile {}.", resp.id.as_str()));
            }
            Ok(())
        }
    }
}

async fn instance_action(
    api: &ApiClient,
    id: &SandboxInstanceId,
    action: &str,
) -> Result<SandboxInstance, CaptainError> {
    api.request_json::<(), _>(
        Method::POST,
        &format!("{INSTANCES_PATH}/{}/{action}", id.as_str()),
        None,
    )
    .await
}

pub async fn handle_sandbox_cmd(
    api: &ApiClient,
    action: SandboxCmd,
    json_mode: bool,
    token_stdin: bool,
) -> Result<(), CaptainError> {
    match action {
        SandboxCmd::Policy { action } => {
            let mission: Mission = match action {
                SandboxPolicyCmd::Show { mission } => {
                    let mid = MissionId::parse(&mission)?;
                    let detail: MissionDetailResponse = api
                        .request_json::<(), _>(
                            Method::GET,
                            &format!("/v1/missions/{}", mid.as_str()),
                            None,
                        )
                        .await?;
                    detail.mission
                }
                SandboxPolicyCmd::Set { mission, policy } => {
                    let mid = MissionId::parse(&mission)?;
                    api.request_json(
                        Method::PATCH,
                        &format!("/v1/missions/{}/sandbox-policy", mid.as_str()),
                        Some(&policy.build()?),
                    )
                    .await?
                }
            };
            if json_mode {
                emit_json(&mission.sandbox_policy)?;
            } else {
                let p = mission.sandbox_policy;
                let profiles = p
                    .profile_ids
                    .iter()
                    .map(SandboxProfileId::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                print_line(&format!(
                    "{} · {:?}  {}\n{:?} · {:?} · VM limit {} · {:?}",
                    mission.captain_name,
                    p.mode,
                    profiles,
                    p.scope,
                    p.routing,
                    p.max_parallel
                        .map_or_else(|| "none".into(), |n| n.to_string()),
                    p.fallback
                ));
            }
            Ok(())
        }
        SandboxCmd::Profile { action } => {
            handle_profile_cmd(api, action, json_mode, token_stdin).await
        }
        SandboxCmd::List {
            mission,
            crewmate,
            all,
        } => {
            let mission_id =
                resolve_list_mission(mission.as_deref(), all, &|name| std::env::var(name).ok())?;
            let worker_id = crewmate
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(WorkerId::parse)
                .transpose()?;
            let path = instances_list_path(mission_id.as_ref(), worker_id.as_ref());
            let resp: ListSandboxInstancesResponse =
                api.request_json::<(), _>(Method::GET, &path, None).await?;
            if json_mode {
                emit_json(&resp)?;
            } else if resp.instances.is_empty() {
                print_line(
                    "No sandbox VMs. One starts when a Captain or crewmate with a sandbox profile runs its first turn.",
                );
            } else {
                for instance in &resp.instances {
                    print_line(&instance_line(instance));
                }
            }
            Ok(())
        }
        SandboxCmd::Show { instance_id } => {
            let id = parse_instance_id(&instance_id)?;
            let instance: SandboxInstance = api
                .request_json::<(), _>(
                    Method::GET,
                    &format!("{INSTANCES_PATH}/{}", id.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&instance)?;
            } else {
                print_instance(&instance);
            }
            Ok(())
        }
        SandboxCmd::Pause { instance_id } => {
            let id = parse_instance_id(&instance_id)?;
            let instance = instance_action(api, &id, "pause").await?;
            if json_mode {
                emit_json(&instance)?;
            } else {
                print_line(&format!(
                    "Paused sandbox {} (state={}).",
                    instance.id.as_str(),
                    instance.state.as_str()
                ));
            }
            Ok(())
        }
        SandboxCmd::Resume { instance_id } => {
            let id = parse_instance_id(&instance_id)?;
            let instance = instance_action(api, &id, "resume").await?;
            if json_mode {
                emit_json(&instance)?;
            } else {
                print_line(&format!(
                    "Resumed sandbox {} (state={}).",
                    instance.id.as_str(),
                    instance.state.as_str()
                ));
            }
            Ok(())
        }
        SandboxCmd::Fork { instance_id, name } => {
            let id = parse_instance_id(&instance_id)?;
            let payload = ForkSandboxRequest { name };
            let fork: SandboxInstance = api
                .request_json(
                    Method::POST,
                    &format!("{INSTANCES_PATH}/{}/fork", id.as_str()),
                    Some(&payload),
                )
                .await?;
            if json_mode {
                emit_json(&fork)?;
            } else {
                print_line(&format!(
                    "Forked sandbox {} into {} (vm {}, state={}).",
                    id.as_str(),
                    fork.id.as_str(),
                    fork.provider_vm_name,
                    fork.state.as_str()
                ));
            }
            Ok(())
        }
        SandboxCmd::Snapshot { instance_id, name } => {
            let id = parse_instance_id(&instance_id)?;
            let payload = SnapshotSandboxRequest { name };
            let resp: SandboxSnapshotResponse = api
                .request_json(
                    Method::POST,
                    &format!("{INSTANCES_PATH}/{}/snapshot", id.as_str()),
                    Some(&payload),
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!(
                    "Saved snapshot {} (\"{}\") of sandbox {}.",
                    resp.snapshot_id,
                    resp.name,
                    resp.instance_id.as_str()
                ));
            }
            Ok(())
        }
        SandboxCmd::Restore {
            instance_id,
            snapshot,
        } => {
            let id = parse_instance_id(&instance_id)?;
            let snapshot_id = snapshot.trim().to_string();
            if snapshot_id.is_empty() {
                return Err(invalid(
                    "--snapshot needs a snapshot ID.",
                    "Pass the ID printed by `helmroom sandbox snapshot`.",
                ));
            }
            let payload = RestoreSandboxRequest { snapshot_id };
            let instance: SandboxInstance = api
                .request_json(
                    Method::POST,
                    &format!("{INSTANCES_PATH}/{}/restore", id.as_str()),
                    Some(&payload),
                )
                .await?;
            if json_mode {
                emit_json(&instance)?;
            } else {
                print_line(&format!(
                    "Restored sandbox {} to snapshot {} (state={}).",
                    instance.id.as_str(),
                    payload.snapshot_id,
                    instance.state.as_str()
                ));
            }
            Ok(())
        }
        SandboxCmd::Expose {
            instance_id,
            port,
            public,
        } => {
            let id = parse_instance_id(&instance_id)?;
            let payload = ExposeSandboxPortRequest { port, public };
            let resp: SandboxExposedPortResponse = api
                .request_json(
                    Method::POST,
                    &format!("{INSTANCES_PATH}/{}/expose-port", id.as_str()),
                    Some(&payload),
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!(
                    "Port {} of sandbox {} is reachable at {} ({}).",
                    resp.port,
                    resp.instance_id.as_str(),
                    resp.url,
                    if resp.public { "public" } else { "private" }
                ));
            }
            Ok(())
        }
        SandboxCmd::Destroy { instance_id } => {
            let id = parse_instance_id(&instance_id)?;
            let resp: DestroySandboxResponse = api
                .request_json::<(), _>(
                    Method::POST,
                    &format!("{INSTANCES_PATH}/{}/destroy", id.as_str()),
                    None,
                )
                .await?;
            if json_mode {
                emit_json(&resp)?;
            } else {
                print_line(&format!("Destroyed sandbox {}.", resp.id.as_str()));
            }
            Ok(())
        }
        SandboxCmd::Assign {
            crewmate,
            profile,
            clear,
        } => {
            let worker_id = WorkerId::parse(crewmate.trim())?;
            let sandbox_profile_id = if clear {
                None
            } else {
                let resolved = resolve_sandbox_flag(api, profile.as_deref()).await?;
                if resolved.is_none() {
                    return Err(invalid(
                        "Specify either --profile <profile_id> or --clear.",
                        "Run `helmroom sandbox assign --help` for usage.",
                    ));
                }
                resolved
            };
            let payload = UpdateWorkerSandboxRequest { sandbox_profile_id };
            let worker: Worker = api
                .request_json(
                    Method::PATCH,
                    &format!("/v1/workers/{}/sandbox", worker_id.as_str()),
                    Some(&payload),
                )
                .await?;
            if json_mode {
                emit_json(&worker)?;
            } else {
                match &worker.sandbox_profile_id {
                    Some(profile_id) => print_line(&format!(
                        "Crewmate {} ({}) now runs in sandbox profile {}.",
                        worker.name,
                        worker.id.as_str(),
                        profile_id.as_str()
                    )),
                    None => print_line(&format!(
                        "Crewmate {} ({}) has no sandbox of its own; it inherits from its Captain or project.",
                        worker.name,
                        worker.id.as_str()
                    )),
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use clap::Parser;
    use serde_json::json;

    use super::*;

    const PROFILE_ID: &str = "sbx-0123456789abcdef0123456789abcdef";

    #[derive(Debug, Parser)]
    struct TestCli {
        #[command(subcommand)]
        cmd: SandboxCmd,
    }

    fn parse(args: &[&str]) -> SandboxCmd {
        let mut argv = vec!["sandbox"];
        argv.extend_from_slice(args);
        TestCli::try_parse_from(argv).expect("parse").cmd
    }

    fn add_args(args: &[&str]) -> ProfileAddArgs {
        let mut argv = vec!["profile", "add"];
        argv.extend_from_slice(args);
        match parse(&argv) {
            SandboxCmd::Profile {
                action: SandboxProfileCmd::Add(args),
            } => *args,
            other => panic!("expected profile add, got {other:?}"),
        }
    }

    fn update_args(args: &[&str]) -> ProfileUpdateArgs {
        let mut argv = vec!["profile", "update", PROFILE_ID];
        argv.extend_from_slice(args);
        match parse(&argv) {
            SandboxCmd::Profile {
                action: SandboxProfileCmd::Update(args),
            } => *args,
            other => panic!("expected profile update, got {other:?}"),
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn policy_flags_preserve_priority_and_validate_pools() -> Result<(), CaptainError> {
        assert!(matches!(
            parse(&["policy", "show", "m-a"]),
            SandboxCmd::Policy {
                action: SandboxPolicyCmd::Show { .. }
            }
        ));
        let SandboxCmd::Policy {
            action: SandboxPolicyCmd::Set { policy, .. },
        } = parse(&[
            "policy",
            "set",
            "m-a",
            "--mode",
            "on",
            "--profiles",
            "sbx-b,sbx-a",
            "--routing",
            "balance",
            "--scope",
            "crew-only",
            "--max-parallel",
            "4",
            "--fallback",
            "queue",
        ])
        else {
            panic!("expected policy")
        };
        let value =
            serde_json::to_value(policy.build()?).map_err(|e| invalid(e.to_string(), ""))?;
        assert_eq!(
            value,
            serde_json::json!({"mode":"on","profile_ids":["sbx-b","sbx-a"],"routing":"balance_load","scope":"crew_only","max_parallel":4,"fallback":"queue"})
        );
        let SandboxCmd::Policy {
            action: SandboxPolicyCmd::Set { policy, .. },
        } = parse(&["policy", "set", "m-a", "--mode", "on"])
        else {
            panic!("expected policy")
        };
        assert!(policy.build().is_err());
        Ok(())
    }

    #[test]
    fn profile_add_builds_the_exact_create_request() {
        let args = add_args(&[
            "--name",
            "Rack one",
            "--kind",
            "rackbay",
            "--endpoint",
            "https://rack.example.com",
            "--auth-env",
            "RACKBAY_TOKEN",
            "--image",
            "ubuntu-24.04",
            "--vcpu",
            "4",
            "--memory-mib",
            "8192",
            "--disk-gib",
            "20",
            "--idle-pause-secs",
            "600",
            "--ttl-secs",
            "86400",
            "--topology",
            "isolated_per_agent",
            "--network-isolated",
            "--callback-url",
            "https://helm.example.com",
            "--extra-config",
            r#"{"cpu":"dedicated:2"}"#,
            "--disabled",
            "--default",
            "--secret-env",
            "MY_RACK_TOKEN",
        ]);
        let request =
            build_create_request(&args, Some("rb_tok_live".to_string())).expect("build request");
        assert_eq!(
            serde_json::to_value(&request).expect("json"),
            json!({
                "name": "Rack one",
                "kind": "rackbay",
                "endpoint_url": "https://rack.example.com",
                "auth_env_var": "RACKBAY_TOKEN",
                "cli_command": "",
                "secret_value": "rb_tok_live",
                "default_image": "ubuntu-24.04",
                "default_vcpu": 4,
                "default_memory_mib": 8192,
                "default_disk_gib": 20,
                "idle_pause_secs": 600,
                "ttl_secs": 86400,
                "topology": "isolated_per_agent",
                "network_isolated": true,
                "callback_url": "https://helm.example.com",
                "extra_config_json": r#"{"cpu":"dedicated:2"}"#,
                "enabled": false,
                "is_default": true
            })
        );

        let minimal = add_args(&["--name", "Box", "--kind", "boxd"]);
        let request = build_create_request(&minimal, None).expect("build minimal");
        let sent = serde_json::to_value(&request).expect("json");
        assert_eq!(sent["kind"], "boxd");
        assert_eq!(sent["topology"], "shared_captain");
        assert_eq!(sent["enabled"], json!(null));
        assert_eq!(sent["is_default"], false);
        assert!(
            sent.get("secret_value").is_none(),
            "no credential field is sent when none was given"
        );
    }

    #[test]
    fn profile_add_refuses_unknown_kinds_topologies_and_bad_extra_config() {
        for (flag, value) in [
            ("--kind", "vmware"),
            ("--topology", "per_planet"),
            ("--extra-config", "[1,2]"),
            ("--extra-config", "{not json"),
        ] {
            let mut argv = vec!["--name", "X"];
            if flag != "--kind" {
                argv.extend_from_slice(&["--kind", "rackbay"]);
            }
            argv.extend_from_slice(&[flag, value]);
            let err = build_create_request(&add_args(&argv), None).expect_err(flag);
            assert_eq!(err.code, ErrorCode::InvalidInput, "{flag} {value}");
        }
    }

    #[test]
    fn there_is_no_flag_that_takes_the_credential_itself() {
        for flag in ["--secret", "--secret-value", "--token", "--password"] {
            let parsed = TestCli::try_parse_from([
                "sandbox", "profile", "add", "--name", "X", "--kind", "boxd", flag, "hunter2",
            ]);
            assert!(parsed.is_err(), "{flag} must not exist");
        }
        let both = TestCli::try_parse_from([
            "sandbox",
            "profile",
            "add",
            "--name",
            "X",
            "--kind",
            "boxd",
            "--secret-env",
            "A",
            "--secret-stdin",
        ]);
        assert!(both.is_err(), "one source for the credential at a time");
    }

    #[test]
    fn the_secret_comes_from_the_named_variable_or_one_line_of_stdin() {
        let lookup = |name: &str| (name == "MY_TOKEN").then(|| "  tok_from_env\n".to_string());
        let mut unused = Cursor::new(Vec::new());
        assert_eq!(
            read_secret(Some("MY_TOKEN"), false, false, &lookup, &mut unused).expect("env"),
            Some("tok_from_env".to_string())
        );

        let mut piped = Cursor::new(b"tok_from_stdin\r\nsecond line is ignored\n".to_vec());
        assert_eq!(
            read_secret(None, true, false, &no_env, &mut piped).expect("stdin"),
            Some("tok_from_stdin".to_string())
        );

        let mut nothing = Cursor::new(Vec::new());
        assert_eq!(
            read_secret(None, false, false, &no_env, &mut nothing).expect("no flag"),
            None
        );
    }

    #[test]
    fn a_missing_or_oversized_secret_is_refused_without_echoing_it() {
        let mut unused = Cursor::new(Vec::new());
        let unset = read_secret(Some("NOT_SET"), false, false, &no_env, &mut unused)
            .expect_err("unset variable");
        assert_eq!(unset.code, ErrorCode::InvalidInput);
        assert!(unset.message.contains("NOT_SET"));

        let blank = |_: &str| Some("   ".to_string());
        assert!(read_secret(Some("BLANK"), false, false, &blank, &mut unused).is_err());
        assert!(read_secret(Some("A=B"), false, false, &no_env, &mut unused).is_err());

        let mut empty = Cursor::new(b"\n".to_vec());
        assert!(read_secret(None, true, false, &no_env, &mut empty).is_err());

        let mut piped = Cursor::new(b"tok\n".to_vec());
        let clash =
            read_secret(None, true, true, &no_env, &mut piped).expect_err("stdin used twice");
        assert!(clash.message.contains("--token-stdin"));

        let huge = "s3cr3t-".repeat(SANDBOX_SECRET_MAX_BYTES);
        let lookup = |_: &str| Some(huge.clone());
        let too_long =
            read_secret(Some("HUGE"), false, false, &lookup, &mut unused).expect_err("too long");
        assert!(
            !too_long.message.contains("s3cr3t") && !too_long.hint.contains("s3cr3t"),
            "an error about a credential never repeats it"
        );
    }

    #[test]
    fn profile_update_sends_only_what_was_given() {
        let request =
            build_update_request(&update_args(&["--name", "Renamed"]), None).expect("rename only");
        assert_eq!(
            serde_json::to_value(&request).expect("json"),
            json!({ "name": "Renamed" })
        );

        let request = build_update_request(
            &update_args(&[
                "--vcpu",
                "none",
                "--memory-mib",
                "4096",
                "--ttl-secs",
                "NONE",
                "--disable",
                "--no-default",
                "--no-network-isolated",
                "--endpoint",
                "",
                "--topology",
                "shared",
            ]),
            None,
        )
        .expect("mixed update");
        assert_eq!(
            serde_json::to_value(&request).expect("json"),
            json!({
                "endpoint_url": "",
                "default_vcpu": null,
                "default_memory_mib": 4096,
                "ttl_secs": null,
                "topology": "shared_captain",
                "network_isolated": false,
                "enabled": false,
                "is_default": false
            })
        );

        let request =
            build_update_request(&update_args(&["--clear-secret"]), None).expect("clear secret");
        assert_eq!(
            serde_json::to_value(&request).expect("json"),
            json!({ "secret_value": "" }),
            "an empty credential tells the daemon to remove the stored one"
        );

        let request = build_update_request(
            &update_args(&["--secret-stdin", "--enable", "--default"]),
            Some("new_tok".to_string()),
        )
        .expect("new secret");
        assert_eq!(
            serde_json::to_value(&request).expect("json"),
            json!({ "secret_value": "new_tok", "enabled": true, "is_default": true })
        );
        assert!(
            !format!("{request:?}").contains("new_tok"),
            "debug output of a request never shows the credential"
        );
    }

    #[test]
    fn profile_update_refuses_nothing_to_do_bad_numbers_and_clashing_flags() {
        let nothing = build_update_request(&update_args(&[]), None).expect_err("no flags");
        assert_eq!(nothing.code, ErrorCode::InvalidInput);
        let bad = build_update_request(&update_args(&["--vcpu", "lots"]), None)
            .expect_err("not a number");
        assert!(bad.message.contains("--vcpu"));
        assert!(build_update_request(&update_args(&["--vcpu=-1"]), None).is_err());

        for clash in [
            vec!["--enable", "--disable"],
            vec!["--default", "--no-default"],
            vec!["--network-isolated", "--no-network-isolated"],
            vec!["--clear-secret", "--secret-stdin"],
            vec!["--clear-secret", "--secret-env", "A"],
        ] {
            let mut argv = vec!["sandbox", "profile", "update", PROFILE_ID];
            argv.extend_from_slice(&clash);
            assert!(TestCli::try_parse_from(argv).is_err(), "{clash:?}");
        }
    }

    #[test]
    fn sandbox_flag_values_are_a_profile_id_or_the_word_default() {
        assert_eq!(
            parse_sandbox_choice(" Default ").expect("default"),
            SandboxChoice::Default
        );
        match parse_sandbox_choice(PROFILE_ID).expect("id") {
            SandboxChoice::Profile(id) => assert_eq!(id.as_str(), PROFILE_ID),
            SandboxChoice::Default => panic!("expected an id"),
        }
        for bad in [
            "",
            "sbx-",
            "sbi-0123456789abcdef0123456789abcdef",
            "../sbx-1",
            "rackbay",
            "sbx-0123456789abcdef0123456789abcdef/probe",
        ] {
            let err = parse_sandbox_choice(bad).expect_err(bad);
            assert_eq!(err.code, ErrorCode::InvalidInput, "{bad}");
        }
    }

    #[test]
    fn ids_are_checked_before_any_request_could_be_built() {
        for bad in [
            "",
            "sbi-",
            "sbx-0123456789abcdef0123456789abcdef",
            "sbi-0123456789abcdef0123456789abcdef/../x",
            "sbi-0123456789abcdef0123456789abcdef?x=1",
            "1",
        ] {
            assert!(parse_instance_id(bad).is_err(), "{bad}");
        }
        for bad in ["", "sbx-", "sbi-0123456789abcdef0123456789abcdef", "x y"] {
            assert!(parse_profile_id(bad).is_err(), "{bad}");
        }
        assert!(parse_instance_id(" sbi-0123456789abcdef0123456789abcdef ").is_ok());
        assert!(parse_profile_id(PROFILE_ID).is_ok());
    }

    #[test]
    fn the_default_profile_is_picked_from_a_listing() {
        let profile = |tail: &str, is_default: bool| -> SandboxProfile {
            serde_json::from_value(json!({
                "id": format!("sbx-{tail}"),
                "workspace_id": "default",
                "name": "P",
                "kind": "boxd",
                "has_secret": false,
                "endpoint_url": "",
                "auth_env_var": "",
                "cli_command": "",
                "default_image": "",
                "default_vcpu": null,
                "default_memory_mib": null,
                "default_disk_gib": null,
                "idle_pause_secs": null,
                "ttl_secs": null,
                "topology": "shared_captain",
                "network_isolated": false,
                "callback_url": "",
                "extra_config_json": "",
                "enabled": true,
                "is_default": is_default,
                "capabilities": {
                    "pause_resume": true, "fork": true, "snapshot_restore": true,
                    "expose_port": true, "host_bound_secrets": true, "desktop_stream": true
                },
                "last_probe_ok": null,
                "last_probe_detail": "",
                "last_probed_at": null,
                "created_at": 1,
                "updated_at": 1
            }))
            .expect("profile fixture")
        };
        let a = profile("0123456789abcdef0123456789abcdef", false);
        let b = profile("fedcba9876543210fedcba9876543210", true);
        assert_eq!(
            pick_default_profile(&[a.clone(), b.clone()])
                .expect("default")
                .as_str(),
            b.id.as_str()
        );
        let none = pick_default_profile(&[a]).expect_err("no default");
        assert_eq!(none.code, ErrorCode::NotFound);
        assert!(profile_line(&b).ends_with("P (default)"));
        assert!(profile_line(&b).contains("no-secret"));
    }

    #[test]
    fn list_filters_default_to_the_callers_own_mission() {
        let env = |name: &str| (name == "HELMROOM_MISSION_ID").then(|| "m-0b188170bb".to_string());
        let mission = resolve_list_mission(None, false, &env).expect("from env");
        assert_eq!(
            mission.as_ref().map(MissionId::as_str),
            Some("m-0b188170bb")
        );
        assert_eq!(
            instances_list_path(mission.as_ref(), None),
            "/v1/sandboxes/instances?mission_id=m-0b188170bb"
        );
        assert!(
            resolve_list_mission(None, true, &env)
                .expect("--all")
                .is_none()
        );
        assert!(
            resolve_list_mission(None, false, &no_env)
                .expect("no env")
                .is_none()
        );
        let explicit = resolve_list_mission(Some("m-1"), false, &env).expect("flag wins");
        let worker = WorkerId::parse("w-2a4f4645").expect("worker id");
        assert_eq!(
            instances_list_path(explicit.as_ref(), Some(&worker)),
            "/v1/sandboxes/instances?mission_id=m-1&worker_id=w-2a4f4645"
        );
        assert_eq!(instances_list_path(None, None), "/v1/sandboxes/instances");
        assert!(resolve_list_mission(Some("not a mission"), false, &no_env).is_err());
    }

    #[test]
    fn instance_subcommands_parse_cleanly() {
        let id = "sbi-0123456789abcdef0123456789abcdef";
        assert!(matches!(parse(&["show", id]), SandboxCmd::Show { .. }));
        assert!(matches!(parse(&["get", id]), SandboxCmd::Show { .. }));
        assert!(matches!(parse(&["pause", id]), SandboxCmd::Pause { .. }));
        assert!(matches!(parse(&["resume", id]), SandboxCmd::Resume { .. }));
        assert!(matches!(
            parse(&["destroy", id]),
            SandboxCmd::Destroy { .. }
        ));
        match parse(&["fork", id, "--name", "try-two"]) {
            SandboxCmd::Fork { name, .. } => assert_eq!(name.as_deref(), Some("try-two")),
            other => panic!("expected fork, got {other:?}"),
        }
        match parse(&["snapshot", id]) {
            SandboxCmd::Snapshot { name, .. } => assert!(name.is_none()),
            other => panic!("expected snapshot, got {other:?}"),
        }
        match parse(&["restore", id, "--snapshot", "snap-1"]) {
            SandboxCmd::Restore { snapshot, .. } => assert_eq!(snapshot, "snap-1"),
            other => panic!("expected restore, got {other:?}"),
        }
        match parse(&["expose", id, "--port", "3000", "--public"]) {
            SandboxCmd::Expose { port, public, .. } => {
                assert_eq!(port, 3000);
                assert!(public);
            }
            other => panic!("expected expose, got {other:?}"),
        }
        assert!(TestCli::try_parse_from(["sandbox", "expose", id, "--port", "0"]).is_err());
        assert!(TestCli::try_parse_from(["sandbox", "expose", id, "--port", "70000"]).is_err());
        assert!(TestCli::try_parse_from(["sandbox", "expose", id]).is_err());
        assert!(TestCli::try_parse_from(["sandbox", "restore", id]).is_err());

        match parse(&["assign", "--crewmate", "w-1", "--profile", PROFILE_ID]) {
            SandboxCmd::Assign {
                crewmate,
                profile,
                clear,
            } => {
                assert_eq!(crewmate, "w-1");
                assert_eq!(profile.as_deref(), Some(PROFILE_ID));
                assert!(!clear);
            }
            other => panic!("expected assign, got {other:?}"),
        }
        assert!(matches!(
            parse(&["assign", "--crewmate", "w-1", "--clear"]),
            SandboxCmd::Assign { clear: true, .. }
        ));
        assert!(TestCli::try_parse_from(["sandbox", "assign", "--crewmate", "w-1"]).is_err());
        assert!(
            TestCli::try_parse_from([
                "sandbox",
                "assign",
                "--crewmate",
                "w-1",
                "--profile",
                PROFILE_ID,
                "--clear"
            ])
            .is_err()
        );
        assert!(TestCli::try_parse_from(["sandbox", "list", "--mission", "m-1", "--all"]).is_err());
    }
}
