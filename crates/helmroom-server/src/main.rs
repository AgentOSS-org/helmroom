#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::fs::{File, OpenOptions, TryLockError};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use helmroom_core::contract::{DEFAULT_APP_PORT, PROTOCOL_VERSION};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::security::redact_secrets;
use helmroom_core::types::WorkspaceId;
use helmroom_core::update::{
    SystemUpdateCheckResponse, UPDATE_SIGNER_IDENTITY, UpgradeDecision, check_upgrade_policy,
    parse_semver,
};
use helmroom_server::updater::{self, ApplyUpdateResult, UpdaterConfig};
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, maybe_migrate_legacy_captain_data_dir};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Debug, Parser)]
#[command(
    name = "helmroomd",
    version,
    about = "Helmroom daemon: agent supervisor, HTTP API, MCP server, and web console"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(about = "Create the first human operator account for VPC deployments")]
    Init {
        #[arg(
            long,
            default_value_os_t = default_data_dir(),
            help = "Data directory for SQLite WAL storage (defaults to OS app data dir or HELMROOM_DATA_DIR)"
        )]
        data_dir: PathBuf,
        #[arg(long, help = "Initial human operator handle")]
        handle: String,
        #[arg(
            long,
            help = "Initial password (10+ characters; prefer interactive prompt or file in production)"
        )]
        password: Option<String>,
        #[arg(long, help = "Read initial password from file instead of argv")]
        password_file: Option<PathBuf>,
    },
    #[command(about = "Run the production Helmroom daemon")]
    Serve {
        #[arg(long, default_value_t = default_listen(), help = "Bind address (default 127.0.0.1:7710)")]
        listen: SocketAddr,
        #[arg(
            long,
            default_value_os_t = default_data_dir(),
            help = "Data directory for SQLite WAL storage (defaults to OS app data dir or HELMROOM_DATA_DIR)"
        )]
        data_dir: PathBuf,
        #[arg(long, help = "Path to compiled web/dist console assets")]
        assets_dir: Option<PathBuf>,
        #[arg(
            long,
            default_value_t = false,
            help = "Set Secure flag on session cookies (enable behind HTTPS)"
        )]
        secure_cookies: bool,
        #[arg(long, help = "Disable the local operator terminal")]
        no_terminal: bool,
    },
    #[command(about = "Start a zero-config simulated 3-crewmate demo on loopback")]
    Demo {
        #[arg(long, default_value_t = default_listen(), help = "Bind address (loopback only)")]
        listen: SocketAddr,
        #[arg(long, help = "Path to compiled web/dist console assets")]
        assets_dir: Option<PathBuf>,
    },
    #[command(about = "Reset a human operator password and revoke active sessions")]
    ResetPassword {
        #[arg(
            long,
            default_value_os_t = default_data_dir(),
            help = "Data directory for SQLite WAL storage (defaults to OS app data dir or HELMROOM_DATA_DIR)"
        )]
        data_dir: PathBuf,
        #[arg(long, help = "Operator handle to recover")]
        handle: String,
        #[arg(long, help = "New password (10+ characters)")]
        password: Option<String>,
        #[arg(long, help = "Read new password from file instead of argv")]
        password_file: Option<PathBuf>,
    },
    #[command(about = "Inspect storage health, provider harnesses, and settings")]
    Doctor {
        #[arg(
            long,
            default_value_os_t = default_data_dir(),
            help = "Data directory for SQLite WAL storage (defaults to OS app data dir or HELMROOM_DATA_DIR)"
        )]
        data_dir: PathBuf,
        #[arg(
            long,
            default_value_t = false,
            help = "Emit redacted plain-text diagnostic bundle"
        )]
        bundle: bool,
    },
    #[command(about = "Create a WAL-consistent 0600 SQLite backup")]
    Backup {
        #[arg(
            long,
            default_value_os_t = default_data_dir(),
            help = "Data directory for SQLite WAL storage (defaults to OS app data dir or HELMROOM_DATA_DIR)"
        )]
        data_dir: PathBuf,
        #[arg(help = "Destination backup file path")]
        dest: PathBuf,
    },
    #[command(about = "Verify and atomically restore a SQLite backup")]
    Restore {
        #[arg(
            long,
            default_value_os_t = default_data_dir(),
            help = "Data directory for SQLite WAL storage (defaults to OS app data dir or HELMROOM_DATA_DIR)"
        )]
        data_dir: PathBuf,
        #[arg(help = "Source backup file path")]
        src: PathBuf,
    },
    #[command(about = "Check for or install signed Helmroom releases")]
    Update(UpdateArgs),
}

/// The flags of `helmroomd update`. They are the flags of `helmroom update`, so either program updates an installation in the same words.
#[derive(Debug, Clone, Default, Args)]
struct UpdateArgs {
    #[arg(
        long,
        default_value_t = false,
        help = "Check for newer signed releases without modifying installed binaries"
    )]
    check: bool,
    #[arg(
        long,
        help = "Install a specific signed release version tag (e.g. v1.1.0); downgrades are always refused"
    )]
    version: Option<String>,
    #[arg(
        long,
        default_value_t = false,
        help = "Do not restart a running local daemon after swapping binaries"
    )]
    no_restart: bool,
    #[arg(
        long,
        help = "Override release mirror base URL (https:// required off loopback)"
    )]
    base_url: Option<String>,
    #[arg(
        long,
        default_value_t = false,
        help = "Emit machine-readable JSON to stdout"
    )]
    json: bool,
}

impl UpdateArgs {
    /// The same request, as the arguments of `helmroom`.
    fn for_the_cli(&self) -> Vec<String> {
        let mut args = vec!["update".to_string()];
        if self.check {
            args.push("--check".to_string());
        }
        if let Some(version) = &self.version {
            args.extend(["--version".to_string(), version.clone()]);
        }
        if self.no_restart {
            args.push("--no-restart".to_string());
        }
        if let Some(base_url) = &self.base_url {
            args.extend(["--base-url".to_string(), base_url.clone()]);
        }
        if self.json {
            args.push("--json".to_string());
        }
        args
    }
}

/// The groups of `helmroomd --help`, in reading order.
// why: clap lists subcommands in one flat block. Every command stands in exactly one group here, and a test keeps it so. They are few enough for one screen, so this page is also the page of every command
const HELP_GROUPS: &[(&str, &[&str])] = &[
    ("Run", &["serve", "demo"]),
    ("Maintenance", &["update", "doctor", "backup", "restore"]),
    ("Auth & VPC", &["init", "reset-password"]),
];

/// The command line of `helmroomd`, with a help page that lists the commands in groups, laid out like `helmroom --help`.
// why: names and descriptions are read from the commands themselves, so the page cannot drift from what clap parses
fn command() -> clap::Command {
    let cmd = Cli::command();
    let styles = cmd.get_styles().clone();
    let (header, literal) = (styles.get_header(), styles.get_literal());
    let mut page = String::from("{before-help}{about-with-newline}\n{usage-heading} {usage}\n\n");
    for (title, names) in HELP_GROUPS {
        let _ = writeln!(page, "{header}{title}:{header:#}");
        for sub in names.iter().filter_map(|name| cmd.find_subcommand(name)) {
            let (name, about) = (sub.get_name(), sub.get_about().unwrap_or_default());
            let _ = writeln!(page, "  {literal}{name:<16}{literal:#}{about}");
        }
        page.push('\n');
    }
    let _ = write!(
        page,
        "{header}Options:{header:#}\n{{options}}\n\nRun '{literal}helmroomd <cmd> --help{literal:#}' for details.{{after-help}}"
    );
    cmd.help_template(page)
}

/// Whether these arguments ask for the page of every command, in the words of `helmroom help --all`.
// why: somebody who learned those words there types them here too. clap's own `help` command takes the names of commands and nothing else, so it would answer with an error
fn asks_for_everything(args: &[std::ffi::OsString]) -> bool {
    let is_all = |arg: &std::ffi::OsString| arg.as_os_str() == "--all";
    let is_help = |arg: &std::ffi::OsString| {
        ["help", "--help", "-h"]
            .iter()
            .any(|word| arg.as_os_str() == *word)
    };
    args.iter().any(is_all)
        && args.iter().any(is_help)
        && args.iter().all(|arg| is_all(arg) || is_help(arg))
}

const APP_IDENTIFIER: &str = "org.agentoss.helmroom";

fn resolve_platform_data_dir(
    override_dir: Option<&std::ffi::OsStr>,
    xdg_data_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    appdata: Option<&std::ffi::OsStr>,
) -> PathBuf {
    if let Some(dir) = override_dir
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_data_home, appdata);
        if let Some(home_dir) = home
            && !home_dir.is_empty()
        {
            return PathBuf::from(home_dir)
                .join("Library")
                .join("Application Support")
                .join(APP_IDENTIFIER);
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (xdg_data_home, home);
        if let Some(app_dir) = appdata
            && !app_dir.is_empty()
        {
            return PathBuf::from(app_dir).join(APP_IDENTIFIER);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = appdata;
        if let Some(xdg) = xdg_data_home {
            let xdg_path = PathBuf::from(xdg);
            if xdg_path.is_absolute() {
                return xdg_path.join(APP_IDENTIFIER);
            }
        }
        if let Some(home_dir) = home
            && !home_dir.is_empty()
        {
            return PathBuf::from(home_dir)
                .join(".local")
                .join("share")
                .join(APP_IDENTIFIER);
        }
    }
    PathBuf::from("./helmroom-data")
}

fn default_data_dir() -> PathBuf {
    // why: align standalone helmroomd CLI storage with the native desktop app_data_dir on Linux, macOS, and Windows so manual daemon restarts never open an empty folder
    let override_dir = std::env::var_os("HELMROOM_DATA_DIR")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("CAPTAIN_DATA_DIR").filter(|v| !v.is_empty()));
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME");
    let home = std::env::var_os("HOME");
    let appdata = std::env::var_os("APPDATA");
    resolve_platform_data_dir(
        override_dir.as_deref(),
        xdg_data_home.as_deref(),
        home.as_deref(),
        appdata.as_deref(),
    )
}

fn run_legacy_migration_if_needed(data_dir: &std::path::Path) -> Result<(), (u8, String)> {
    match maybe_migrate_legacy_captain_data_dir(data_dir) {
        Ok(true) => {
            eprintln!(
                "Migrated legacy org.agentoss.captain data into {} (original folder preserved untouched).",
                data_dir.display()
            );
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(e) => Err((e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint))),
    }
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], DEFAULT_APP_PORT))
}

fn read_secret_arg(inline: Option<String>, file: Option<PathBuf>) -> Result<String, String> {
    if let Some(p) = file {
        return std::fs::read_to_string(&p)
            .map(|s| s.trim().to_string())
            .map_err(|e| format!("failed reading password file: {e}"));
    }
    inline.ok_or_else(|| "pass --password-file <path> or --password <value>".to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|v| v == "--internal-pty-child")
    {
        return helmroom_server::run_pty_child().await;
    }
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();

    let mut asked: Vec<_> = std::env::args_os().collect();
    // why: `help --all` asks for the page that `--help` prints. clap is given that word and prints the page itself, so there is one page with one way to print it, and it names the program by what it was started as: `helmroomd.exe` on Windows
    if asked.get(1..).is_some_and(asks_for_everything) {
        asked.truncate(1);
        asked.push("--help".into());
    }
    let cli = match Cli::from_arg_matches(&command().get_matches_from(asked)) {
        Ok(cli) => cli,
        Err(err) => err.exit(),
    };
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            // why: a command that has already said what went wrong passes on its exit code alone
            if !msg.is_empty() {
                eprintln!("error: {msg}");
            }
            ExitCode::from(code)
        }
    }
}

const RELEASE_NOTES_URL: &str = "https://github.com/AgentOSS-org/helmroom/releases/tag/";
const RESTART_NOTE: &str = "A running helmroomd keeps the old version until it restarts: run `helmroom restart`, or stop it and start `helmroomd serve` again.";

/// The `helmroom` CLI of this installation: the one in the folder of this program.
// why: a `helmroom` found on PATH can belong to another installation, and would update that one instead of this
fn sibling_cli() -> Option<PathBuf> {
    let exe = updater::clean_current_exe_path(&std::env::current_exe().ok()?);
    let name = if cfg!(windows) {
        "helmroom.exe"
    } else {
        "helmroom"
    };
    let cli = exe.parent()?.join(name);
    cli.is_file().then_some(cli)
}

/// `helmroomd update`: the signed update that `helmroom update` does, for whoever has the daemon at hand.
async fn run_update(args: &UpdateArgs) -> Result<(), (u8, String)> {
    if let Some(cli) = sibling_cli() {
        // why: the CLI also restarts a running daemon and waits until it is healthy again. It knows the daemon's address and token, which this program does not
        let status = Command::new(&cli)
            .args(args.for_the_cli())
            .status()
            .map_err(|err| {
                (
                    1u8,
                    format!(
                        "could not start `{}`: {err} (hint: Reinstall Helmroom: curl -fsSL https://helmroom.dev/install.sh | sh)",
                        cli.display()
                    ),
                )
            })?;
        return match status.code() {
            Some(0) => Ok(()),
            Some(code) => Err((u8::try_from(code).unwrap_or(1), String::new())),
            None => Err((
                1,
                "`helmroom update` was stopped before it finished (hint: Run `helmroomd update` again.)"
                    .to_string(),
            )),
        };
    }
    match update_from_here(args).await {
        Ok(report) => {
            println!("{report}");
            Ok(())
        }
        Err(err) if args.json => {
            eprintln!(
                "{}",
                serde_json::to_string(&err.envelope()).unwrap_or_default()
            );
            Err((err.code.cli_exit_code(), String::new()))
        }
        Err(err) => Err((
            err.code.cli_exit_code(),
            format!("{err} (hint: {})", err.hint),
        )),
    }
}

/// Updates the folder of this program with the daemon's own verified updater, and returns what to print.
// why: a server that was given `helmroomd` alone has no `helmroom` next to it, and must still be able to update itself
async fn update_from_here(args: &UpdateArgs) -> Result<String, CaptainError> {
    let mut cfg = UpdaterConfig::production();
    let given = |text: &Option<String>| {
        text.as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    if let Some(base_url) = given(&args.base_url) {
        cfg.base_url = base_url;
    }
    let found = updater::check_for_update(&cfg).await?;
    if args.check {
        return Ok(check_report(&found, args.json));
    }
    let wanted = given(&args.version);
    let target = parse_semver(wanted.as_deref().unwrap_or(&found.latest_version))?.canonical_tag();
    if check_upgrade_policy(&cfg.current_version, &target)? == UpgradeDecision::UpToDate {
        return Ok(up_to_date_report(&found, &target, args.json));
    }
    let done = updater::apply_update(&cfg, wanted.as_deref()).await?;
    Ok(updated_report(&done, args.json))
}

/// Where the release notes of the version with this tag are.
fn release_notes_url(tag: &str) -> String {
    format!("{RELEASE_NOTES_URL}{tag}")
}

/// The line that says where to read what changed in the version with this tag, in the words of `helmroom update`.
fn whats_new(tag: &str) -> String {
    format!("What's new: {}", release_notes_url(tag))
}

fn pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn check_report(found: &SystemUpdateCheckResponse, is_json: bool) -> String {
    if is_json {
        return pretty(&json!({
            "status": if found.update_available { "update_available" } else { "up_to_date" },
            "current_version": found.current_version,
            "latest_version": found.latest_version,
            "update_available": found.update_available,
            "target_triple": found.target_triple,
            "install_dir": found.install_dir,
            "can_self_update": found.can_self_update,
            "cannot_self_update_reason": found.cannot_self_update_reason,
            "base_url": found.base_url,
            "signed_by": found.signed_by,
            "published_ts": found.published_ts,
            "release_notes_url": release_notes_url(&found.latest_version),
        }));
    }
    if !found.update_available {
        return format!(
            "Up to date ({}) - verified by {} via {}",
            found.current_version, found.signed_by, found.base_url
        );
    }
    let mut report = format!(
        "Update available: {} -> {} (verified by {} via {})\n{}\n  Target         : {}\n  Install dir    : {}\n",
        found.current_version,
        found.latest_version,
        found.signed_by,
        found.base_url,
        whats_new(&found.latest_version),
        found.target_triple,
        found.install_dir
    );
    match &found.cannot_self_update_reason {
        Some(reason) => {
            let _ = write!(report, "  Warning        : {reason}");
        }
        None => report.push_str("  Run `helmroomd update` to download, verify, and install."),
    }
    report
}

fn up_to_date_report(found: &SystemUpdateCheckResponse, target: &str, is_json: bool) -> String {
    if is_json {
        return pretty(&json!({
            "status": "up_to_date",
            "current_version": found.current_version,
            "latest_version": target,
            "updated": false,
            "restarted": false,
            "install_dir": found.install_dir,
            "signed_by": found.signed_by,
        }));
    }
    format!("Helmroom {} is already up to date.", found.current_version)
}

fn updated_report(done: &ApplyUpdateResult, is_json: bool) -> String {
    if is_json {
        return pretty(&json!({
            "status": "updated",
            "previous_version": done.previous_version,
            "installed_version": done.installed_version,
            "updated": true,
            "restarted": false,
            "daemon_version": null,
            "restart_note": RESTART_NOTE,
            "install_dir": done.install_dir,
            "signed_by": UPDATE_SIGNER_IDENTITY,
            "release_notes_url": release_notes_url(&done.installed_version),
        }));
    }
    format!(
        "Updated Helmroom {} -> {} in {}\n{}\n{RESTART_NOTE}",
        done.previous_version,
        done.installed_version,
        done.install_dir,
        whats_new(&done.installed_version)
    )
}

async fn run(cli: Cli) -> Result<(), (u8, String)> {
    match cli.command {
        Commands::Init {
            data_dir,
            handle,
            password,
            password_file,
        } => {
            let pw = read_secret_arg(password, password_file).map_err(|m| (2u8, m))?;
            run_legacy_migration_if_needed(&data_dir)?;
            let store = CaptainStore::open(data_dir.join("helmroom.db"))
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            let op = store
                .create_operator(&WorkspaceId::default_workspace(), &handle, &pw)
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            println!(
                "Initialized operator '{}' (id: {}) in {}",
                op.handle,
                op.id,
                data_dir.display()
            );
            Ok(())
        }
        Commands::ResetPassword {
            data_dir,
            handle,
            password,
            password_file,
        } => {
            let pw = read_secret_arg(password, password_file).map_err(|m| (2u8, m))?;
            run_legacy_migration_if_needed(&data_dir)?;
            let store = CaptainStore::open(data_dir.join("helmroom.db"))
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            store
                .reset_operator_password(&WorkspaceId::default_workspace(), &handle, &pw)
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            println!("Password reset for '{handle}' and all active sessions revoked.");
            Ok(())
        }
        Commands::Doctor { data_dir, bundle } => {
            run_legacy_migration_if_needed(&data_dir)?;
            let db_path = data_dir.join("helmroom.db");
            let store = Arc::new(
                CaptainStore::open(&db_path)
                    .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?,
            );
            let sup = Supervisor::new(
                Arc::clone(&store),
                RuntimeMode::Live,
                format!("http://127.0.0.1:{DEFAULT_APP_PORT}"),
            );
            let integrity = store.integrity_check().unwrap_or_else(|e| e.message);
            let providers = sup.probe_providers();
            let ready = providers.iter().filter(|p| p.available).count();
            let report = format!(
                "helmroom_version={}\nprotocol={PROTOCOL_VERSION}\ndata_dir={}\ndb_integrity={integrity}\nproviders_ready={ready}/{}\ntelemetry=off\n",
                env!("CARGO_PKG_VERSION"),
                data_dir.display(),
                providers.len()
            );
            if bundle {
                println!("{}", redact_secrets(&report));
            } else {
                println!("helmroomd doctor ({})", env!("CARGO_PKG_VERSION"));
                println!("  sqlite integrity : {integrity}");
                println!("  providers ready  : {ready}/{}", providers.len());
                for p in providers {
                    let mark = if p.available { "READY" } else { "MISSING" };
                    println!("    - {:<12} {:<8} ({})", p.display_name, mark, p.binary);
                }
            }
            Ok(())
        }
        Commands::Backup { data_dir, dest } => {
            run_legacy_migration_if_needed(&data_dir)?;
            let store = CaptainStore::open(data_dir.join("helmroom.db"))
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            store
                .backup_to(&dest)
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            println!("Backup written to {}", dest.display());
            Ok(())
        }
        Commands::Restore { data_dir, src } => {
            // why: replacing the database under a running daemon loses its writes and can corrupt the copy
            let _lock = if data_dir.is_dir() {
                match try_lock_data_dir(&data_dir) {
                    Ok(None) => return Err(data_dir_in_use(&data_dir)),
                    Ok(lock) => lock,
                    Err(_) => None,
                }
            } else {
                None
            };
            let dest = data_dir.join("helmroom.db");
            CaptainStore::restore_from(&src, &dest)
                .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?;
            println!("Restored {} from {}", dest.display(), src.display());
            Ok(())
        }
        Commands::Serve {
            listen,
            data_dir,
            assets_dir,
            secure_cookies,
            no_terminal,
        } => {
            serve_daemon(
                listen,
                data_dir,
                assets_dir,
                secure_cookies,
                no_terminal,
                RuntimeMode::Live,
            )
            .await
        }
        Commands::Update(args) => run_update(&args).await,
        Commands::Demo { listen, assets_dir } => {
            if !listen.ip().is_loopback() {
                return Err((
                    2,
                    "helmroomd demo must bind to loopback (127.0.0.1 or ::1).".to_string(),
                ));
            }
            let tmp = tempfile::tempdir().map_err(|e| (1u8, format!("tempdir failed: {e}")))?;
            let path = tmp.path().to_path_buf();
            let res = serve_daemon(
                listen,
                path,
                assets_dir,
                false,
                true,
                RuntimeMode::SimulatedDemo,
            )
            .await;
            drop(tmp);
            res
        }
    }
}

async fn bind_with_restart_retry(listen: SocketAddr) -> Result<TcpListener, std::io::Error> {
    // why: tolerate brief EADDRINUSE handoff while a previously running helmroomd finishes draining during self-update restart
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match TcpListener::bind(listen).await {
            Ok(listener) => return Ok(listener),
            Err(err)
                if err.kind() == std::io::ErrorKind::AddrInUse
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

fn respawn_daemon_detached(
    exe: &Path,
    listen: SocketAddr,
    data_dir: &Path,
    assets_dir: Option<&Path>,
    secure_cookies: bool,
    no_terminal: bool,
    mode: RuntimeMode,
) -> Result<u32, String> {
    let mut cmd = Command::new(exe);
    match mode {
        RuntimeMode::Live => {
            cmd.args(["serve", "--listen", &listen.to_string(), "--data-dir"])
                .arg(data_dir);
            if let Some(assets) = assets_dir {
                cmd.arg("--assets-dir").arg(assets);
            }
            if no_terminal {
                cmd.arg("--no-terminal");
            }
            if secure_cookies {
                cmd.arg("--secure-cookies");
            }
        }
        RuntimeMode::SimulatedDemo => {
            cmd.args(["demo", "--listen", &listen.to_string()]);
            if let Some(assets) = assets_dir {
                cmd.arg("--assets-dir").arg(assets);
            }
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null());
    if let Ok(log_file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join("helmroomd.log"))
    {
        cmd.stderr(Stdio::from(log_file));
    } else {
        cmd.stderr(Stdio::null());
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // why: run the respawned daemon in its own process group with null stdio so parent exit never signals it
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(helmroom_core::platform::WINDOWS_BACKGROUND);
    }

    let child = cmd.spawn().map_err(|err| {
        format!(
            "failed spawning replacement daemon '{}': {err}",
            exe.display()
        )
    })?;
    Ok(child.id())
}

/// Marks a data directory as in use by this process.
///
/// The OS drops the lock when the process ends, so a crash never leaves a stale one.
struct DataDirLock {
    _lock: Option<File>,
    pid_path: PathBuf,
}

impl Drop for DataDirLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.pid_path);
    }
}

fn try_lock_data_dir(data_dir: &Path) -> std::io::Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data_dir.join("helmroomd.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(err),
    }
}

fn data_dir_in_use(data_dir: &Path) -> (u8, String) {
    (
        ErrorCode::Conflict.cli_exit_code(),
        format!(
            "another helmroomd is using {} (hint: stop it first, or pass a different --data-dir)",
            data_dir.display()
        ),
    )
}

async fn lock_data_dir(data_dir: &Path) -> Result<DataDirLock, (u8, String)> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| (1u8, format!("failed creating {}: {e}", data_dir.display())))?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let lock = loop {
        match try_lock_data_dir(data_dir) {
            Ok(Some(file)) => break Some(file),
            Ok(None) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(None) => return Err(data_dir_in_use(data_dir)),
            Err(err) => {
                // why: some network filesystems have no locks, and the daemon worked there before
                eprintln!("could not lock {}: {err}", data_dir.display());
                break None;
            }
        }
    };
    let pid_path = data_dir.join("helmroomd.pid");
    let _ = std::fs::write(&pid_path, format!("{}\n", std::process::id()));
    Ok(DataDirLock {
        _lock: lock,
        pid_path,
    })
}

/// The URL agents on this machine use to reach a daemon bound to `bound`.
fn local_daemon_url(bound: SocketAddr) -> String {
    // why: the CLI refuses plain http to 0.0.0.0, which would cut agents off from their own daemon
    let ip = match bound.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    format!("http://{}", SocketAddr::new(ip, bound.port()))
}

async fn serve_daemon(
    listen: SocketAddr,
    data_dir: PathBuf,
    assets_dir: Option<PathBuf>,
    secure_cookies: bool,
    no_terminal: bool,
    mode: RuntimeMode,
) -> Result<(), (u8, String)> {
    let initial_exe = std::env::current_exe()
        .ok()
        .map(|p| helmroom_server::updater::clean_current_exe_path(&p));
    if let Some(dir) = initial_exe.as_deref().and_then(Path::parent) {
        helmroom_core::platform::remove_stale_old_binaries(dir);
    }

    // why: take the port and the data directory before touching the database, so a second daemon can never migrate it under the first
    let listener = bind_with_restart_retry(listen)
        .await
        .map_err(|e| (1u8, format!("failed binding {listen}: {e}")))?;
    let bound = listener.local_addr().unwrap_or(listen);
    let data_dir_lock = lock_data_dir(&data_dir).await?;

    if mode == RuntimeMode::Live {
        run_legacy_migration_if_needed(&data_dir)?;
    }
    let store = Arc::new(
        CaptainStore::open(data_dir.join("helmroom.db"))
            .map_err(|e| (e.code.cli_exit_code(), format!("{e} (hint: {})", e.hint)))?,
    );
    let supervisor = Arc::new(Supervisor::new(
        Arc::clone(&store),
        mode,
        local_daemon_url(bound),
    ));
    if mode == RuntimeMode::SimulatedDemo {
        supervisor
            .seed_demo_workspace()
            .map_err(|e| (e.code.cli_exit_code(), e.message))?;
    } else {
        // why: run startup PID adoption and recovery only after binding the listener so a second helmroomd failing with EADDRINUSE never spawns duplicate turns against the active daemon's database
        supervisor.recover_runs_on_startup();
        supervisor.start_process_watchdog();
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    if mode == RuntimeMode::Live {
        helmroom_server::scheduler::start_scheduler_loop(
            Arc::clone(&store),
            Arc::clone(&supervisor),
            shutdown_rx.clone(),
        );
        helmroom_server::maintenance::start_store_maintenance_loop(
            Arc::clone(&store),
            shutdown_rx.clone(),
        );
    }
    let state = Arc::new(
        AppState::new(
            store,
            supervisor,
            AppConfig {
                listen: bound,
                data_dir: data_dir.clone(),
                assets_dir: assets_dir.clone(),
                secure_cookies,
                no_terminal,
                allow_unbootstrapped_loopback: true,
            },
            shutdown_rx,
        )
        .map_err(|e| (1u8, e.message))?
        .with_shutdown_tx(shutdown_tx.clone()),
    );

    eprintln!(
        "helmroomd v{} listening on http://{bound} mode={} protocol={PROTOCOL_VERSION} data_dir={} telemetry=off",
        env!("CARGO_PKG_VERSION"),
        mode.as_str(),
        data_dir.display()
    );

    if mode == RuntimeMode::Live {
        // why: warming through the cache means a console that asks at the same moment joins this fetch instead of starting a second one
        state
            .model_cache
            .refresh_in_background(&state.store, &WorkspaceId::default_workspace());
        tokio::spawn(
            Arc::clone(&state.usage_refresher)
                .run_background_loop(WorkspaceId::default_workspace(), state.shutdown_rx.clone()),
        );
    }

    #[cfg(windows)]
    if let Some(path) = &initial_exe {
        let _ = state.terminals.helper.set(path.clone());
    }
    let router =
        build_router(Arc::clone(&state)).into_make_service_with_connect_info::<SocketAddr>();
    let mut api_shutdown_rx = shutdown_tx.subscribe();
    let shutdown_tx_for_signal = shutdown_tx.clone();
    let server_fut = axum::serve(listener, router).with_graceful_shutdown(async move {
        tokio::select! {
            () = shutdown_signal() => {
                let _ = shutdown_tx_for_signal.send(true);
            }
            () = async {
                while !*api_shutdown_rx.borrow() {
                    if api_shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => {}
        }
    });

    let mut drain_watch = shutdown_tx.subscribe();
    let serve_result = tokio::select! {
        res = server_fut => Some(res),
        () = async {
            while !*drain_watch.borrow() {
                if drain_watch.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
            state.terminals.begin_shutdown();
            // why: bound graceful drain to 3s so an idle keep-alive socket can never hang daemon restart
            tokio::time::sleep(Duration::from_secs(3)).await;
        } => {
            eprintln!("helmroomd drain timeout (3s) reached; closing listener");
            None
        }
    };

    state.terminals.shutdown().await;
    if state.restart_requested() {
        let exe_path = std::env::current_exe()
            .ok()
            .map(|p| helmroom_server::updater::clean_current_exe_path(&p))
            .or(initial_exe)
            .ok_or_else(|| {
                (
                    1u8,
                    "could not resolve helmroomd executable path for restart".to_string(),
                )
            })?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(data_dir_lock);
        let pid = respawn_daemon_detached(
            &exe_path,
            bound,
            &data_dir,
            assets_dir.as_deref(),
            secure_cookies,
            no_terminal,
            mode,
        )
        .map_err(|msg| (1u8, msg))?;
        eprintln!(
            "helmroomd respawned replacement daemon from {} (pid={pid})",
            exe_path.display()
        );
        return Ok(());
    }

    match serve_result {
        Some(Ok(())) | None => Ok(()),
        Some(Err(e)) => Err((1u8, format!("server exited with error: {e}"))),
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn help_lists_every_command_once_under_its_group() {
        let cmd = command();
        let page = cmd.clone().render_help().to_string();
        let mut from = 0;
        for heading in [
            "Usage: helmroomd <COMMAND>",
            "Run:",
            "  serve           Run the production Helmroom daemon",
            "  demo            ",
            "Maintenance:",
            "  update          Check for or install signed Helmroom releases",
            "  doctor          ",
            "  backup          ",
            "  restore         ",
            "Auth & VPC:",
            "  init            ",
            "  reset-password  ",
            "Options:",
            "  -h, --help",
            "Run 'helmroomd <cmd> --help' for details.",
        ] {
            let at = page[from..].find(heading);
            assert!(
                at.is_some(),
                "`{heading}` is missing or out of order:\n{page}"
            );
            from += at.unwrap_or(0) + heading.len();
        }
        assert!(!page.contains("Commands:"), "{page}");
        assert!(!page.contains('\x1b'), "plain help has no control codes");
        // why: the page is for one screen: a window of 24 rows shows 23 lines and the next prompt, and one of 80 columns breaks a longer line in two
        assert_eq!(page.lines().count(), 23, "{page}");
        for line in page.lines() {
            assert!(line.chars().count() <= 80, "wider than 80: `{line}`");
        }

        let asks = |args: &[&str]| {
            asks_for_everything(
                &args
                    .iter()
                    .map(std::ffi::OsString::from)
                    .collect::<Vec<_>>(),
            )
        };
        for args in [
            &["help", "--all"][..],
            &["--help", "--all"],
            &["-h", "--all"],
        ] {
            assert!(asks(args), "{args:?}");
        }
        for args in [
            &[][..],
            &["help"],
            &["--all"],
            &["update", "--help", "--all"],
        ] {
            assert!(!asks(args), "{args:?}");
        }

        let grouped: Vec<&str> = HELP_GROUPS
            .iter()
            .flat_map(|(_, names)| names.iter().copied())
            .collect();
        let real: Vec<&str> = cmd
            .get_subcommands()
            .map(clap::Command::get_name)
            .filter(|name| *name != "help")
            .collect();
        for name in &real {
            assert_eq!(
                grouped.iter().filter(|other| other == &name).count(),
                1,
                "`{name}` must be in exactly one help group"
            );
        }
        assert_eq!(grouped.len(), real.len(), "{grouped:?} against {real:?}");
    }

    #[test]
    fn update_takes_the_flags_of_the_cli_and_passes_them_on_unchanged() -> Result<(), clap::Error> {
        let cli = Cli::try_parse_from([
            "helmroomd",
            "update",
            "--check",
            "--version",
            "v9.9.9",
            "--no-restart",
            "--base-url",
            "http://127.0.0.1:9",
            "--json",
        ])?;
        let Commands::Update(args) = cli.command else {
            panic!("`update` parses as the update command");
        };
        assert_eq!(
            args.for_the_cli(),
            [
                "update",
                "--check",
                "--version",
                "v9.9.9",
                "--no-restart",
                "--base-url",
                "http://127.0.0.1:9",
                "--json"
            ]
        );
        assert_eq!(UpdateArgs::default().for_the_cli(), ["update"]);
        let page = command()
            .find_subcommand_mut("update")
            .map(|update| update.render_help().to_string())
            .unwrap_or_default();
        for flag in [
            "--check",
            "--version <VERSION>",
            "--no-restart",
            "--base-url <BASE_URL>",
            "--json",
        ] {
            assert!(page.contains(flag), "`{flag}` in:\n{page}");
        }
        Ok(())
    }

    fn found(latest: &str, reason: Option<&str>) -> SystemUpdateCheckResponse {
        SystemUpdateCheckResponse {
            current_version: "v1.3.0".to_string(),
            latest_version: latest.to_string(),
            update_available: latest != "v1.3.0",
            target_triple: "x86_64-unknown-linux-gnu".to_string(),
            install_dir: "/opt/helmroom".to_string(),
            can_self_update: reason.is_none(),
            cannot_self_update_reason: reason.map(str::to_string),
            base_url: "https://get.helmroom.dev".to_string(),
            signed_by: UPDATE_SIGNER_IDENTITY.to_string(),
            published_ts: Some(1_700_000_000),
        }
    }

    #[test]
    fn a_check_says_what_is_new_and_how_to_get_it() {
        assert_eq!(
            check_report(&found("v1.3.0", None), false),
            "Up to date (v1.3.0) - verified by release@agentoss.org via https://get.helmroom.dev"
        );
        assert_eq!(
            check_report(&found("v1.4.0", None), false),
            "Update available: v1.3.0 -> v1.4.0 (verified by release@agentoss.org via https://get.helmroom.dev)\nWhat's new: https://github.com/AgentOSS-org/helmroom/releases/tag/v1.4.0\n  Target         : x86_64-unknown-linux-gnu\n  Install dir    : /opt/helmroom\n  Run `helmroomd update` to download, verify, and install."
        );
        let locked = check_report(&found("v1.4.0", Some("not writable")), false);
        assert!(
            locked.ends_with("  Warning        : not writable"),
            "{locked}"
        );

        let json: serde_json::Value =
            serde_json::from_str(&check_report(&found("v1.4.0", None), true)).unwrap_or_default();
        assert_eq!(json["status"], "update_available");
        assert_eq!(json["latest_version"], "v1.4.0");
        assert_eq!(json["update_available"], true);
        assert_eq!(json["can_self_update"], true);
        assert_eq!(json["cannot_self_update_reason"], serde_json::Value::Null);
        assert_eq!(json["signed_by"], "release@agentoss.org");
        assert_eq!(
            json["release_notes_url"],
            "https://github.com/AgentOSS-org/helmroom/releases/tag/v1.4.0"
        );
    }

    #[test]
    fn an_update_from_here_says_that_a_running_daemon_still_has_to_restart() {
        let done = ApplyUpdateResult {
            previous_version: "v1.3.0".to_string(),
            installed_version: "v1.4.0".to_string(),
            install_dir: "/opt/helmroom".to_string(),
        };
        let said = updated_report(&done, false);
        assert!(
            said.starts_with("Updated Helmroom v1.3.0 -> v1.4.0 in /opt/helmroom\n"),
            "{said}"
        );
        assert!(
            said.contains(
                "\nWhat's new: https://github.com/AgentOSS-org/helmroom/releases/tag/v1.4.0\n"
            ),
            "{said}"
        );
        assert!(said.ends_with(RESTART_NOTE), "{said}");
        let json: serde_json::Value =
            serde_json::from_str(&updated_report(&done, true)).unwrap_or_default();
        assert_eq!(json["status"], "updated");
        assert_eq!(
            json["release_notes_url"],
            "https://github.com/AgentOSS-org/helmroom/releases/tag/v1.4.0"
        );
        assert_eq!(json["updated"], true);
        assert_eq!(json["restarted"], false);
        assert_eq!(json["restart_note"], RESTART_NOTE);

        assert_eq!(
            up_to_date_report(&found("v1.3.0", None), "v1.3.0", false),
            "Helmroom v1.3.0 is already up to date."
        );
        let json: serde_json::Value =
            serde_json::from_str(&up_to_date_report(&found("v1.3.0", None), "v1.3.0", true))
                .unwrap_or_default();
        assert_eq!(json["status"], "up_to_date");
        assert_eq!(json["updated"], false);
    }

    #[test]
    fn agents_get_a_reachable_loopback_url() -> Result<(), std::net::AddrParseError> {
        for (bound, url) in [
            ("0.0.0.0:7710", "http://127.0.0.1:7710"),
            ("[::]:7710", "http://[::1]:7710"),
            ("127.0.0.1:41234", "http://127.0.0.1:41234"),
            ("192.168.1.5:7710", "http://192.168.1.5:7710"),
        ] {
            assert_eq!(local_daemon_url(bound.parse()?), url);
        }
        Ok(())
    }

    #[test]
    fn default_data_dir_respects_override_and_platform_conventions() {
        let overridden = resolve_platform_data_dir(
            Some(OsStr::new("/custom/helmroom-store")),
            Some(OsStr::new("/xdg/data")),
            Some(OsStr::new("/home/tester")),
            Some(OsStr::new("C:\\Users\\tester\\AppData\\Roaming")),
        );
        assert_eq!(overridden, PathBuf::from("/custom/helmroom-store"));

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let xdg = resolve_platform_data_dir(
                None,
                Some(OsStr::new("/var/lib/xdg")),
                Some(OsStr::new("/home/tester")),
                None,
            );
            assert_eq!(xdg, PathBuf::from("/var/lib/xdg/org.agentoss.helmroom"));

            let rel_xdg = resolve_platform_data_dir(
                None,
                Some(OsStr::new("relative/xdg")),
                Some(OsStr::new("/home/tester")),
                None,
            );
            assert_eq!(
                rel_xdg,
                PathBuf::from("/home/tester/.local/share/org.agentoss.helmroom")
            );
        }

        let fallback = resolve_platform_data_dir(None, None, None, None);
        assert_eq!(fallback, PathBuf::from("./helmroom-data"));
    }
}
