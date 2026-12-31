use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::{remove_stale_old_binaries, user_home_dir};
use serde_json::json;

use crate::config::{config_path, legacy_config_path};
use crate::open_cmd::{APP_IDENTIFIER, data_dir_override, default_daemon_data_dir};

const LEGACY_APP_IDENTIFIER: &str = "org.agentoss.captain";
const DAEMON_LOCK_FILE: &str = "helmroomd.lock";
const DAEMON_PID_FILE: &str = "helmroomd.pid";
const DAEMON_STOP_TIMEOUT: Duration = Duration::from_secs(12);

const HOME_FILES: [&str; 12] = [
    ".local/bin/helmroom",
    ".local/bin/helmroomd",
    ".local/bin/helmroom-desktop",
    ".local/bin/helmroom.exe",
    ".local/bin/helmroomd.exe",
    ".local/bin/helmroom-desktop.exe",
    ".local/share/applications/helmroom.desktop",
    ".local/share/bash-completion/completions/helmroom",
    ".local/share/zsh/site-functions/_helmroom",
    ".zfunc/_helmroom",
    ".config/fish/completions/helmroom.fish",
    ".config/systemd/user/helmroomd.service",
];

/// Everything Helmroom creates in a data directory, besides `helmroom.db*` and `captain.db*`.
const DATA_ENTRIES: [&str; 13] = [
    ".legacy-captain-migration-stage",
    "auth.token",
    "captaind.log",
    "daemon.json",
    "helmroomd.log",
    DAEMON_LOCK_FILE,
    DAEMON_PID_FILE,
    "media_cache",
    "pdf_cache",
    "profiles",
    "runs",
    "shared",
    "skills",
];

#[derive(Debug, Default)]
struct Report {
    removed: Vec<PathBuf>,
    failed: Vec<(PathBuf, String)>,
    kept: Vec<PathBuf>,
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn is_database_file(name: &str) -> bool {
    ["helmroom.db", "captain.db", "helmroom.restore.tmp"]
        .iter()
        .any(|db| {
            name.strip_prefix(db)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '.']))
        })
}

#[cfg(unix)]
fn make_dirs_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        make_dirs_writable(&entry.path());
    }
}

#[cfg(not(unix))]
fn make_dirs_writable(_dir: &Path) {}

/// Deletes a file, link, or directory tree. A path that is already gone counts as deleted.
fn remove_any(path: &Path) -> io::Result<()> {
    let result = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).or_else(|_| {
            // why: agents leave read-only folders behind, such as the Go module cache
            make_dirs_writable(path);
            fs::remove_dir_all(path)
        }),
        Ok(_) => fs::remove_file(path).or_else(|err| move_running_program_aside(path, err)),
        Err(err) => Err(err),
    };
    match result {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

// why: Windows refuses to delete a running program, including this one, but lets it be renamed
fn move_running_program_aside(path: &Path, err: io::Error) -> io::Result<()> {
    if !cfg!(windows) || path.extension().is_none_or(|ext| ext != "exe") {
        return Err(err);
    }
    let name = format!("helmroom-uninstalled-{}.exe.old", std::process::id());
    fs::rename(path, std::env::temp_dir().join(name)).map_err(|_| err)
}

impl Report {
    fn remove(&mut self, path: &Path, dry_run: bool) {
        if !exists(path) {
            return;
        }
        match if dry_run { Ok(()) } else { remove_any(path) } {
            Ok(()) => self.removed.push(path.to_path_buf()),
            Err(err) => self.failed.push((path.to_path_buf(), err.to_string())),
        }
    }

    fn remove_data_dir(&mut self, dir: &Path, dry_run: bool) {
        if !exists(dir) {
            return;
        }
        // why: deleting a link would report success and leave the data it points to
        let real = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let is_ours = dir
            .file_name()
            .is_some_and(|n| n == APP_IDENTIFIER || n == LEGACY_APP_IDENTIFIER);
        if is_ours && real == dir {
            self.remove(dir, dry_run);
            return;
        }
        // why: a custom folder may hold the user's own files, or be their home directory
        let entries = match fs::read_dir(&real) {
            Ok(entries) => entries,
            Err(err) => {
                self.failed.push((real, err.to_string()));
                return;
            }
        };
        let failed_before = self.failed.len();
        let mut kept = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if is_ours || is_database_file(&name) || DATA_ENTRIES.contains(&name.as_ref()) {
                self.remove(&entry.path(), dry_run);
            } else {
                kept.push(entry.path());
            }
        }
        if !kept.is_empty() {
            self.kept.append(&mut kept);
        } else if self.failed.len() == failed_before {
            self.remove(&real, dry_run);
            if real != dir {
                self.remove(dir, dry_run);
            }
        }
    }

    fn remove_legacy_config(&mut self, dry_run: bool) {
        let path = legacy_config_path();
        self.remove(&path, dry_run);
        if !dry_run && let Some(dir) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            // why: `captain` is a common name, so the folder goes only when nothing else is in it
            let _ = fs::remove_dir(dir);
        }
    }
}

pub(crate) fn is_daemon_lock_held(data_dir: &Path) -> bool {
    File::open(data_dir.join(DAEMON_LOCK_FILE))
        .is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Finds daemons older than the lock file by asking which `helmroomd` has the database open.
#[cfg(unix)]
fn find_unlocked_daemon_pids(data_dir: &Path) -> Vec<String> {
    let db = data_dir.join("helmroom.db");
    let run = |program: &str, args: &[&std::ffi::OsStr]| {
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    };
    if !db.is_file() {
        return Vec::new();
    }
    run("lsof", &["-t".as_ref(), "--".as_ref(), db.as_os_str()])
        .split_whitespace()
        .filter(|pid| {
            run(
                "ps",
                &["-o".as_ref(), "comm=".as_ref(), "-p".as_ref(), pid.as_ref()],
            )
            .contains("helmroomd")
        })
        .map(str::to_string)
        .collect()
}

#[cfg(not(unix))]
fn find_unlocked_daemon_pids(_data_dir: &Path) -> Vec<String> {
    Vec::new()
}

fn signal_stop(pid: &str) {
    let mut cmd = if cfg!(windows) {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/F", "/PID", pid]);
        cmd
    } else {
        let mut cmd = Command::new("kill");
        cmd.args(["-TERM", pid]);
        cmd
    };
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Stops the daemon that uses `data_dir`. Returns whether one was running.
fn stop_daemon(data_dir: &Path, dry_run: bool) -> Result<bool, CaptainError> {
    let locked = is_daemon_lock_held(data_dir);
    let pids = if locked {
        fs::read_to_string(data_dir.join(DAEMON_PID_FILE))
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|pid| pid.parse::<u32>().is_ok_and(|p| p > 1))
            .into_iter()
            .collect()
    } else {
        find_unlocked_daemon_pids(data_dir)
    };
    if !locked && pids.is_empty() {
        return Ok(false);
    }
    if dry_run {
        return Ok(true);
    }
    for pid in &pids {
        signal_stop(pid);
    }
    let deadline = Instant::now() + DAEMON_STOP_TIMEOUT;
    while !pids.is_empty() && Instant::now() < deadline {
        let running = if locked {
            is_daemon_lock_held(data_dir)
        } else {
            !find_unlocked_daemon_pids(data_dir).is_empty()
        };
        if !running {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(CaptainError::new(
        ErrorCode::Conflict,
        format!(
            "The Helmroom daemon using {} did not stop, so nothing was removed.",
            data_dir.display()
        ),
        "Quit Helmroom, end the `helmroomd` process, and run the command again.",
    ))
}

pub fn handle_uninstall(
    json_mode: bool,
    purge_data: bool,
    dry_run: bool,
) -> Result<(), CaptainError> {
    let data_dir = default_daemon_data_dir();
    let daemon_stopped = stop_daemon(&data_dir, dry_run)?;
    let home = user_home_dir();

    let mut report = Report::default();
    if let Some(home) = &home {
        for rel in HOME_FILES {
            report.remove(&home.join(rel), dry_run);
        }
        if !dry_run {
            remove_stale_old_binaries(&home.join(".local").join("bin"));
        }
    }

    if purge_data {
        report.remove_data_dir(&data_dir, dry_run);
        // why: with an override set, the default folder belongs to another install and must survive
        if data_dir_override().is_none()
            && let Some(parent) = data_dir.parent()
        {
            report.remove_data_dir(&parent.join(LEGACY_APP_IDENTIFIER), dry_run);
        }
        let config = config_path();
        match config.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(dir) => report.remove(dir, dry_run),
            None => report.remove(&config, dry_run),
        }
        report.remove_legacy_config(dry_run);
        let state_root = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home.map(|h| h.join(".local").join("state")));
        if let Some(root) = state_root {
            report.remove(&root.join("helmroom"), dry_run);
        }
    }

    print_report(&report, json_mode, purge_data, dry_run, daemon_stopped)?;
    if report.failed.is_empty() {
        return Ok(());
    }
    Err(CaptainError::new(
        ErrorCode::Internal,
        format!("Could not remove {} path(s).", report.failed.len()),
        "Close any program using these files, check their permissions, and run the command again.",
    ))
}

fn print_report(
    report: &Report,
    json_mode: bool,
    purge_data: bool,
    dry_run: bool,
    daemon_stopped: bool,
) -> Result<(), CaptainError> {
    let text = |p: &PathBuf| p.display().to_string();
    if json_mode {
        return crate::emit_json(&json!({
            "dry_run": dry_run,
            "purge_data": purge_data,
            "daemon_stopped": daemon_stopped && !dry_run,
            "paths": report.removed.iter().map(text).collect::<Vec<_>>(),
            "failed": report
                .failed
                .iter()
                .map(|(p, err)| json!({ "path": text(p), "error": err }))
                .collect::<Vec<_>>(),
            "kept": report.kept.iter().map(text).collect::<Vec<_>>(),
        }));
    }

    let count = report.removed.len();
    if dry_run {
        if daemon_stopped {
            crate::print_out("Dry run: would stop the running daemon.");
        }
        crate::print_out(&format!("Dry run: would remove {count} path(s)."));
    } else {
        if daemon_stopped {
            crate::print_out("Stopped the Helmroom daemon.");
        }
        crate::print_out(&format!("Uninstalled {count} path(s)."));
    }
    for path in &report.removed {
        crate::print_out(&format!("  {}", path.display()));
    }
    for (path, err) in &report.failed {
        crate::print_out(&format!("Could not remove {}: {err}", path.display()));
    }
    for path in &report.kept {
        crate::print_out(&format!(
            "Kept {} (not created by Helmroom).",
            path.display()
        ));
    }
    if !purge_data {
        crate::print_out("User config and data preserved (pass --purge-data to remove).");
    } else if !dry_run && report.failed.is_empty() {
        crate::print_out("User data purged.");
    }
    Ok(())
}
