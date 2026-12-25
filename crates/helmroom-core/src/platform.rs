//! Home lookup, CLI discovery, and binary replacement rules that differ between Windows, macOS, and Linux.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `CREATE_NO_WINDOW`: a console program gets a hidden console instead of flashing a visible one.
pub const WINDOWS_NO_WINDOW: u32 = 0x0800_0000;
/// `CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`, for processes that outlive their parent.
// why: DETACHED_PROCESS leaves the daemon with no console, so Windows opens a visible one for every CLI it starts
pub const WINDOWS_BACKGROUND: u32 = 0x0000_0200 | WINDOWS_NO_WINDOW;

const MAX_SHIM_BYTES: u64 = 16 * 1024;

#[must_use]
pub fn home_dir_from(home: Option<OsString>, user_profile: Option<OsString>) -> Option<PathBuf> {
    home.filter(|v| !v.is_empty())
        .or_else(|| user_profile.filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// The user's home directory. Windows sets `USERPROFILE` and usually leaves `HOME` unset.
#[must_use]
pub fn user_home_dir() -> Option<PathBuf> {
    home_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

#[must_use]
pub fn expand_home_from(raw: &str, home: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    let Some(home) = home else {
        return PathBuf::from(trimmed);
    };
    if trimmed == "~" {
        return home.to_path_buf();
    }
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| cfg!(windows).then(|| trimmed.strip_prefix("~\\")).flatten());
    // why: `join` drops `home` when the remainder is itself rooted, so `~//x` would resolve to `/x`
    let rooted = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    rest.map_or_else(
        || PathBuf::from(trimmed),
        |rest| home.join(rest.trim_start_matches(rooted)),
    )
}

#[must_use]
pub fn expand_home(raw: &str) -> PathBuf {
    expand_home_from(raw, user_home_dir().as_deref())
}

/// The `tar` to run. On Windows this is the bundled bsdtar.
#[must_use]
pub fn tar_program() -> PathBuf {
    // why: Git for Windows puts GNU tar on PATH, which cannot read zip files and takes `C:` for a remote host
    if cfg!(windows)
        && let Some(root) = std::env::var_os("SystemRoot").filter(|v| !v.is_empty())
    {
        let bundled = PathBuf::from(root).join("System32").join("tar.exe");
        if bundled.is_file() {
            return bundled;
        }
    }
    PathBuf::from("tar")
}

/// File names to look for when `binary` is run by its bare name.
#[must_use]
pub fn executable_names(binary: &str, windows: bool) -> Vec<String> {
    let lower = binary.to_ascii_lowercase();
    if !windows
        || [".exe", ".cmd", ".bat", ".com"]
            .iter()
            .any(|ext| lower.ends_with(ext))
    {
        return vec![binary.to_string()];
    }
    // why: npm also installs an extensionless sh script that Windows cannot start, so it must never match
    [".exe", ".cmd", ".bat"]
        .iter()
        .map(|ext| format!("{binary}{ext}"))
        .collect()
}

#[must_use]
pub fn find_executable_in_dir(dir: &Path, binary: &str) -> Option<PathBuf> {
    executable_names(binary, cfg!(windows))
        .into_iter()
        .map(|name| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Resolves an explicit path, trying the Windows extensions when the path has none.
#[must_use]
pub fn find_executable_at(path: &Path) -> Option<PathBuf> {
    match (path.parent(), path.file_name().and_then(|n| n.to_str())) {
        (Some(dir), Some(name)) => find_executable_in_dir(dir, name),
        _ => path.is_file().then(|| path.to_path_buf()),
    }
}

/// What to start for a CLI: a program and the arguments that go before the caller's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTarget {
    pub program: PathBuf,
    pub prefix_args: Vec<OsString>,
}

/// Follows an npm or pnpm `.cmd` shim to the program it starts. Other paths come back unchanged.
// why: cmd.exe cannot pass an argument that contains a newline and stops at 8191 characters, which rules out most prompts
#[must_use]
pub fn resolve_launch_target(
    path: &Path,
    find_node: impl FnOnce() -> Option<PathBuf>,
) -> LaunchTarget {
    let unchanged = LaunchTarget {
        program: path.to_path_buf(),
        prefix_args: Vec::new(),
    };
    let is_shim = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if !is_shim || !std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_SHIM_BYTES) {
        return unchanged;
    }
    let (Some(dir), Ok(script)) = (path.parent(), std::fs::read_to_string(path)) else {
        return unchanged;
    };
    let Some((target, node_flags)) = parse_shim(&script, dir) else {
        return unchanged;
    };
    if !target.is_file() {
        return unchanged;
    }
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "exe" {
        return LaunchTarget {
            program: target,
            prefix_args: Vec::new(),
        };
    }
    if !matches!(ext.as_str(), "js" | "cjs" | "mjs") {
        return unchanged;
    }
    let bundled_node = dir.join("node.exe");
    let node = if bundled_node.is_file() {
        Some(bundled_node)
    } else {
        find_node()
    };
    let Some(program) = node else {
        return unchanged;
    };
    let mut prefix_args: Vec<OsString> = node_flags.into_iter().map(OsString::from).collect();
    prefix_args.push(target.into_os_string());
    LaunchTarget {
        program,
        prefix_args,
    }
}

fn parse_shim(script: &str, dir: &Path) -> Option<(PathBuf, Vec<String>)> {
    let line = script.lines().rev().find(|l| l.contains("%*"))?;
    let before_args = line.split("%*").next()?.trim_end();
    let quoted = before_args.strip_suffix('"')?;
    let (head, target) = quoted.rsplit_once('"')?;
    let relative = ["%dp0%\\", "%~dp0\\", "%~dp0"]
        .iter()
        .find_map(|prefix| target.strip_prefix(prefix))?;
    let mut path = dir.to_path_buf();
    for part in relative.split(['\\', '/']).filter(|p| !p.is_empty()) {
        if part.contains('%') {
            return None;
        }
        path.push(part);
    }
    let after_program = head.rsplit_once('"').map_or(head, |(_, rest)| rest);
    let flags = after_program
        .split_whitespace()
        .filter(|token| token.starts_with("--"))
        .map(str::to_string)
        .collect();
    Some((path, flags))
}

/// Moves each `(new, final)` file into place and restores every original if any move fails.
///
/// Windows cannot overwrite a running program but can rename it, so the original moves to `<name>.old`.
pub fn swap_files_with_rollback(files: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut done: Vec<(Option<PathBuf>, &Path)> = Vec::with_capacity(files.len());
    for (new, dest) in files {
        if let Err(reason) = swap_one(new, dest, &mut done) {
            for (backup, dest) in done.iter().rev() {
                let _ = std::fs::remove_file(dest);
                if let Some(backup) = backup {
                    let _ = std::fs::rename(backup, dest);
                }
            }
            for (new, _) in files {
                let _ = std::fs::remove_file(new);
            }
            return Err(reason);
        }
    }
    Ok(())
}

fn swap_one<'a>(
    new: &Path,
    dest: &'a Path,
    done: &mut Vec<(Option<PathBuf>, &'a Path)>,
) -> Result<(), String> {
    let mut backup = None;
    if dest.exists() {
        let old = free_backup_path(dest)
            .ok_or_else(|| format!("no free .old name for '{}'", dest.display()))?;
        std::fs::rename(dest, &old)
            .map_err(|err| format!("could not move '{}' to .old: {err}", dest.display()))?;
        backup = Some(old);
    }
    if let Err(err) = std::fs::rename(new, dest) {
        if let Some(old) = &backup {
            let _ = std::fs::rename(old, dest);
        }
        return Err(format!("could not replace '{}': {err}", dest.display()));
    }
    done.push((backup, dest));
    Ok(())
}

fn free_backup_path(dest: &Path) -> Option<PathBuf> {
    let name = dest.file_name()?.to_str()?;
    // why: after an update without a restart the first .old file is still running and cannot be deleted
    (0..32)
        .map(|n| match n {
            0 => dest.with_file_name(format!("{name}.old")),
            n => dest.with_file_name(format!("{name}.{n}.old")),
        })
        .find(|candidate| {
            let _ = std::fs::remove_file(candidate);
            !candidate.exists()
        })
}

/// Deletes the `.old` programs that earlier Windows updates left in `install_dir`.
pub fn remove_stale_old_binaries(install_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let is_ours = ["helmroom.exe.", "helmroomd.exe.", "helmroom-desktop.exe."]
            .iter()
            .any(|prefix| name.starts_with(prefix));
        if is_ours && name.ends_with(".old") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("helmroom-core-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, body).expect("write");
    }

    #[test]
    fn home_falls_back_to_the_windows_profile() {
        let profile = Some(OsString::from("C:\\Users\\ada"));
        assert_eq!(
            home_dir_from(None, profile.clone()),
            Some(PathBuf::from("C:\\Users\\ada"))
        );
        assert_eq!(
            home_dir_from(Some(OsString::new()), profile.clone()),
            Some(PathBuf::from("C:\\Users\\ada"))
        );
        assert_eq!(
            home_dir_from(Some(OsString::from("/home/ada")), profile),
            Some(PathBuf::from("/home/ada"))
        );
        assert_eq!(home_dir_from(None, None), None);
    }

    #[test]
    fn tilde_expands_only_at_the_start() {
        let home = Path::new("/home/ada");
        assert_eq!(expand_home_from(" ~ ", Some(home)), home);
        assert_eq!(expand_home_from("~/x", Some(home)), home.join("x"));
        assert_eq!(expand_home_from("~bob/x", Some(home)), Path::new("~bob/x"));
        assert_eq!(expand_home_from("~/x", None), Path::new("~/x"));
    }

    #[test]
    fn windows_lookup_never_matches_the_extensionless_npm_script() {
        assert_eq!(
            executable_names("codex", true),
            ["codex.exe", "codex.cmd", "codex.bat"]
        );
        assert_eq!(executable_names("codex.CMD", true), ["codex.CMD"]);
        assert_eq!(executable_names("codex", false), ["codex"]);
    }

    #[test]
    fn npm_and_pnpm_shims_resolve_to_the_real_program() {
        let tmp = TempDir::new("shims");
        let dir = &tmp.0;
        let script = dir.join("node_modules").join("tool").join("cli.js");
        let native = dir.join("node_modules").join("native").join("tool.exe");
        write(&script, "");
        write(&native, "");
        let node = PathBuf::from("node-on-path");

        let npm = dir.join("npm.cmd");
        write(
            &npm,
            "@ECHO off\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\" --no-warnings=DEP0040 \"%dp0%\\node_modules\\tool\\cli.js\" %*\r\n",
        );
        assert_eq!(
            resolve_launch_target(&npm, || Some(node.clone())),
            LaunchTarget {
                program: node.clone(),
                prefix_args: vec!["--no-warnings=DEP0040".into(), script.clone().into()],
            }
        );
        assert_eq!(resolve_launch_target(&npm, || None).program, npm);

        let pnpm = dir.join("pnpm.CMD");
        write(
            &pnpm,
            "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\node_modules\\tool\\cli.js\" %*\r\n) ELSE (\r\n  node  \"%~dp0\\node_modules\\tool\\cli.js\" %*\r\n)\r\n",
        );
        assert_eq!(
            resolve_launch_target(&pnpm, || Some(node.clone())).prefix_args,
            [OsString::from(script)]
        );

        let exe_shim = dir.join("native.cmd");
        write(
            &exe_shim,
            "@ECHO off\r\n\"%dp0%\\node_modules\\native\\tool.exe\"   %*\r\n",
        );
        assert_eq!(
            resolve_launch_target(&exe_shim, || None),
            LaunchTarget {
                program: native,
                prefix_args: Vec::new(),
            }
        );

        let custom = dir.join("claude-acc1.cmd");
        write(
            &custom,
            "@set CLAUDE_CONFIG_DIR=C:\\acc1\r\n@claude.exe %*\r\n",
        );
        assert_eq!(resolve_launch_target(&custom, || None).program, custom);
    }

    #[test]
    fn failed_swap_restores_every_original() {
        let tmp = TempDir::new("swap");
        let at = |name: &str| tmp.0.join(name);
        write(&at("a.exe"), "a1");
        write(&at("b.exe"), "b1");
        write(&at("a.new"), "a2");
        let files = [(at("a.new"), at("a.exe")), (at("missing.new"), at("b.exe"))];
        assert!(swap_files_with_rollback(&files).is_err());
        assert_eq!(std::fs::read(at("a.exe")).expect("a"), b"a1");
        assert_eq!(std::fs::read(at("b.exe")).expect("b"), b"b1");

        write(&at("a.new"), "a2");
        swap_files_with_rollback(&files[..1]).expect("swap");
        assert_eq!(std::fs::read(at("a.exe")).expect("a"), b"a2");
        assert_eq!(std::fs::read(at("a.exe.old")).expect("old"), b"a1");
    }

    #[test]
    fn a_locked_backup_does_not_block_the_next_swap() {
        let tmp = TempDir::new("locked");
        let at = |name: &str| tmp.0.join(name);
        write(&at("a.exe"), "a1");
        write(&at("a.new"), "a2");
        // why: remove_file fails on a directory, which stands in for a .old program that is still running
        std::fs::create_dir(at("a.exe.old")).expect("dir");
        swap_files_with_rollback(&[(at("a.new"), at("a.exe"))]).expect("swap");
        assert_eq!(std::fs::read(at("a.exe")).expect("a"), b"a2");
        assert_eq!(std::fs::read(at("a.exe.1.old")).expect("old"), b"a1");
    }

    #[test]
    fn stale_cleanup_removes_only_helmroom_backups() {
        let tmp = TempDir::new("stale");
        for name in ["helmroomd.exe.old", "helmroom.exe.2.old", "notes.old"] {
            write(&tmp.0.join(name), "x");
        }
        remove_stale_old_binaries(&tmp.0);
        assert!(!tmp.0.join("helmroomd.exe.old").exists());
        assert!(!tmp.0.join("helmroom.exe.2.old").exists());
        assert!(tmp.0.join("notes.old").exists());
    }
}

#[cfg(test)]
#[path = "platform_proptests.rs"]
mod proptests;
