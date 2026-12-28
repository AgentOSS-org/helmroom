#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

/// A throwaway home directory with a full Helmroom install in it.
struct Install {
    home: PathBuf,
}

impl Drop for Install {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn write(path: &Path, body: &str) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    fs::write(path, body)
}

fn fill_data_dir(dir: &Path) -> std::io::Result<()> {
    for file in [
        "helmroom.db",
        "helmroom.db-wal",
        "helmroom.db.pre-v27.bak",
        "helmroomd.log",
        "shared/m-1/notes.md",
        "profiles/claude/seat/.claude.json",
    ] {
        write(&dir.join(file), "secret")?;
    }
    Ok(())
}

impl Install {
    fn new() -> std::io::Result<Self> {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!(
            "helmroom-uninstall-qa-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home)?;
        let install = Self {
            home: fs::canonicalize(&home)?,
        };
        fill_data_dir(&install.data_dir())?;
        write(&install.legacy_dir().join("captain.db"), "old")?;
        write(&install.config(), "url = \"http://127.0.0.1:7710\"\n")?;
        write(&install.home.join(".local/state/helmroom/x"), "x")?;
        write(&install.home.join(".local/bin/helmroom"), "bin")?;
        write(&install.home.join(".local/bin/helmroomd"), "bin")?;
        write(&install.home.join(".local/bin/other"), "bin")?;
        Ok(install)
    }

    fn data_root(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.join("Library").join("Application Support")
        } else if cfg!(windows) {
            self.home.join("AppData")
        } else {
            self.home.join("xdg-data")
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.data_root().join("org.agentoss.helmroom")
    }

    fn legacy_dir(&self) -> PathBuf {
        self.data_root().join("org.agentoss.captain")
    }

    fn config(&self) -> PathBuf {
        self.home.join(".config/helmroom/config.toml")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_helmroom"));
        cmd.args(args)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", self.data_root())
            .env("XDG_DATA_HOME", self.data_root())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .stdin(Stdio::null());
        for name in ["URL", "TOKEN", "DATA_DIR"] {
            cmd.env_remove(format!("HELMROOM_{name}"))
                .env_remove(format!("CAPTAIN_{name}"));
        }
        cmd
    }

    fn run(&self, args: &[&str]) -> std::io::Result<Output> {
        self.command(args).output()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn purge_data_deletes_every_helmroom_folder() -> TestResult {
    let install = Install::new()?;
    let out = install.run(&["uninstall", "--purge-data", "--json"])?;
    assert!(out.status.success(), "{}", stderr(&out));
    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["failed"], serde_json::json!([]));
    assert_eq!(report["kept"], serde_json::json!([]));
    let data_dir = install.data_dir().display().to_string();
    assert!(
        report["paths"]
            .as_array()
            .is_some_and(|p| p.iter().any(|v| v == data_dir.as_str())),
        "{report}"
    );

    for gone in [
        install.data_dir(),
        install.legacy_dir(),
        install.home.join(".config/helmroom"),
        install.home.join(".local/state/helmroom"),
        install.home.join(".local/bin/helmroom"),
        install.home.join(".local/bin/helmroomd"),
    ] {
        assert!(!gone.exists(), "{} must be deleted", gone.display());
    }
    assert!(install.home.join(".local/bin/other").exists());

    let again = install.run(&["uninstall", "--purge-data"])?;
    assert!(again.status.success(), "{}", stderr(&again));
    Ok(())
}

#[test]
fn uninstall_and_dry_run_preserve_data() -> TestResult {
    let install = Install::new()?;
    let dry = install.run(&["uninstall", "--purge-data", "--dry-run"])?;
    assert!(dry.status.success(), "{}", stderr(&dry));
    let text = String::from_utf8(dry.stdout)?;
    assert!(
        text.contains(&install.data_dir().display().to_string()),
        "{text}"
    );
    assert!(!text.contains("purged"), "{text}");
    assert!(install.home.join(".local/bin/helmroom").exists());

    let plain = install.run(&["uninstall"])?;
    assert!(plain.status.success(), "{}", stderr(&plain));
    assert!(!install.home.join(".local/bin/helmroom").exists());
    assert!(install.data_dir().join("shared/m-1/notes.md").exists());
    assert!(install.legacy_dir().join("captain.db").exists());
    assert!(install.config().exists());
    Ok(())
}

#[test]
fn purge_of_a_custom_folder_spares_other_files_and_the_default_folder() -> TestResult {
    let install = Install::new()?;
    let custom = install.home.join("projects");
    fill_data_dir(&custom)?;
    write(&custom.join("thesis.txt"), "mine")?;

    let out = install
        .command(&["uninstall", "--purge-data", "--json"])
        .env("HELMROOM_DATA_DIR", &custom)
        .output()?;
    assert!(out.status.success(), "{}", stderr(&out));
    let left: Vec<_> = fs::read_dir(&custom)?
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left, ["thesis.txt"]);
    let report: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(report["kept"].as_array().map(Vec::len), Some(1), "{report}");
    assert!(install.data_dir().join("helmroom.db").exists());
    assert!(install.legacy_dir().join("captain.db").exists());

    fs::remove_file(custom.join("thesis.txt"))?;
    fill_data_dir(&custom)?;
    let out = install
        .command(&["uninstall", "--purge-data"])
        .env("HELMROOM_DATA_DIR", &custom)
        .output()?;
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!custom.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn purge_follows_a_linked_data_folder_and_removes_read_only_folders() -> TestResult {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let install = Install::new()?;
    let real = install.home.join("big-disk");
    fs::rename(install.data_dir(), &real)?;
    symlink(&real, install.data_dir())?;
    let locked = real.join("shared/m-1/cache");
    write(&locked.join("mod.go"), "x")?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555))?;
    let outside = install.home.join("outside.txt");
    fs::write(&outside, "mine")?;
    symlink(&outside, real.join("shared/m-1/link"))?;

    let out = install.run(&["uninstall", "--purge-data"])?;
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!real.exists(), "the linked folder must be deleted");
    assert!(fs::symlink_metadata(install.data_dir()).is_err());
    assert!(
        outside.exists(),
        "links inside the data must not be followed"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn purge_reports_what_it_could_not_delete() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let install = Install::new()?;
    fs::set_permissions(install.data_root(), fs::Permissions::from_mode(0o555))?;
    let probe = install.data_root().join("probe");
    let runs_as_root = fs::write(&probe, "").is_ok();
    let out = install.run(&["uninstall", "--purge-data"])?;
    fs::set_permissions(install.data_root(), fs::Permissions::from_mode(0o755))?;
    if runs_as_root {
        return Ok(());
    }
    let text = String::from_utf8(out.stdout)?;
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("Could not remove"), "{text}");
    assert!(!text.contains("User data purged"), "{text}");
    Ok(())
}

#[test]
fn a_broken_config_file_does_not_block_uninstall_or_repair() -> TestResult {
    let install = Install::new()?;
    fs::write(install.config(), "url = = nonsense")?;

    let show = install.run(&["config", "show"])?;
    assert_eq!(show.status.code(), Some(2), "{}", stderr(&show));
    let completions = install.run(&["completions", "bash"])?;
    assert!(completions.status.success(), "{}", stderr(&completions));

    let fixed = install.run(&["config", "set-url", "http://127.0.0.1:7999"])?;
    assert!(fixed.status.success(), "{}", stderr(&fixed));
    assert!(fs::read_to_string(install.config())?.contains("7999"));
    let backup = install.config().with_extension("toml.bak");
    assert_eq!(fs::read_to_string(backup)?, "url = = nonsense");

    fs::write(install.config(), "url = = nonsense")?;
    let out = install.run(&["uninstall", "--purge-data"])?;
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!install.data_dir().exists());
    Ok(())
}

#[test]
fn mcp_config_write_never_replaces_a_file_it_cannot_parse() -> TestResult {
    let install = Install::new()?;
    let path = install.home.join(".claude.json");
    let args = ["mcp", "config", "--client", "claude-code", "--write"];

    let with_comment = "{\n  // keep me\n  \"theme\": \"dark\"\n}";
    fs::write(&path, with_comment)?;
    let out = install.run(&args)?;
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&path)?, with_comment);

    fs::write(&path, r#"{"theme":"dark"}"#)?;
    let out = install.run(&args)?;
    assert!(out.status.success(), "{}", stderr(&out));
    let merged: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    assert_eq!(merged["theme"], "dark");
    assert!(merged["mcpServers"]["helmroom"].is_object());
    Ok(())
}
