#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions, TryLockError};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use helmroom_core::contract::{DEFAULT_APP_PORT, PROTOCOL_VERSION};
use helmroom_core::error::ErrorCode;
use helmroom_core::security::redact_secrets;
use helmroom_core::types::WorkspaceId;
use helmroom_server::{AppConfig, AppState, RuntimeMode, Supervisor, build_router};
use helmroom_store::{CaptainStore, maybe_migrate_legacy_captain_data_dir};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Debug, Parser)]
#[command(
    name = "helmroomd",
    version,
    about = "Helmroom coordination daemon: agent supervisor, HTTP API, MCP server, and web console"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    #[command(about = "Bootstrap an initial human operator account for VPC deployments")]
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
    #[command(about = "Start an ephemeral zero-config simulated 3-worker demo on loopback")]
    Demo {
        #[arg(long, default_value_t = default_listen(), help = "Bind address (loopback only)")]
        listen: SocketAddr,
        #[arg(long, help = "Path to compiled web/dist console assets")]
        assets_dir: Option<PathBuf>,
    },
    #[command(about = "Reset a human operator password over local SSH and revoke active sessions")]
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
    #[command(about = "Inspect daemon storage health, provider harnesses, and effective settings")]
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

    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(code)
        }
    }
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
