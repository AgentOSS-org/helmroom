//! Looks at the Helmroom host for what each sandbox provider needs: a credential variable, the provider's own program, a custom driver.
// why: the console offers a provider the host is already set up for with nothing left to type. This module only looks: it starts no program, opens no connection and never returns the value of a variable.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use helmroom_core::sandbox::{
    MAX_DISCOVERED_SANDBOX_CLIS, SANDBOX_CUSTOM_CLI_PREFIX, SandboxDetectResponse, SandboxKind,
    SandboxProviderDetection, validate_sandbox_cli_command,
};

/// Reads one variable of the daemon's environment by name.
pub type HostEnvLookup = Arc<dyn Fn(&str) -> Option<OsString> + Send + Sync>;

/// The most `PATH` folders one scan reads.
const MAX_PATH_DIRS: usize = 256;
/// The most folder entries one scan looks at across all of `PATH`.
// why: a request must end even when `PATH` names a folder with millions of files
const MAX_SCANNED_ENTRIES: usize = 200_000;

/// The environment the daemon process itself was started with.
#[must_use]
pub fn process_env() -> HostEnvLookup {
    Arc::new(|name| std::env::var_os(name))
}

/// The value of a variable, when it is one the daemon can use as a credential.
// why: this is the one rule for "set": a blank value or one that is not valid text reaches no provider, so it is never reported as present
pub fn usable_env_value(env: &HostEnvLookup, name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    env(name)
        .and_then(|value| value.into_string().ok())
        .filter(|value| !value.trim().is_empty())
}

/// The absolute folders of `PATH`, in search order.
// why: a relative entry would be read against the daemon's working directory, which says nothing about what is installed
fn path_dirs(env: &HostEnvLookup) -> Vec<PathBuf> {
    let Some(raw) = env("PATH") else {
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    std::env::split_paths(&raw)
        .filter(|dir| dir.is_absolute())
        .filter(|dir| seen.insert(dir.clone()))
        .take(MAX_PATH_DIRS)
        .collect()
}

/// True when `path` is a file the operating system would start. A symlink counts when what it points at does.
#[cfg(unix)]
fn is_program_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// True when `path` is a file the operating system would start. A symlink counts when what it points at does.
#[cfg(not(unix))]
fn is_program_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// The file names under which the program `name` can exist in a `PATH` folder.
#[cfg(not(windows))]
fn program_file_names(name: &str, _started_by_the_daemon: bool) -> Vec<String> {
    vec![name.to_string()]
}

/// The file names under which the program `name` can exist in a `PATH` folder.
// why: Windows starts `name` as `name.exe` only, so a `.cmd` wrapper counts just for a program a person runs in their own shell
#[cfg(windows)]
fn program_file_names(name: &str, started_by_the_daemon: bool) -> Vec<String> {
    let mut names = vec![format!("{name}.exe")];
    if !started_by_the_daemon {
        names.push(format!("{name}.cmd"));
    }
    names
}

fn program_on_path(dirs: &[PathBuf], name: &str, started_by_the_daemon: bool) -> bool {
    let names = program_file_names(name, started_by_the_daemon);
    dirs.iter()
        .any(|dir| names.iter().any(|file| is_program_file(&dir.join(file))))
}

/// True when a file name can be a custom driver on this operating system.
#[cfg(not(windows))]
fn has_driver_file_name(name: &str) -> bool {
    name.starts_with(SANDBOX_CUSTOM_CLI_PREFIX)
}

/// True when a file name can be a custom driver on this operating system.
// why: Windows has no executable bit, so the ending is what tells a program from a file that merely sits in the folder
#[cfg(windows)]
fn has_driver_file_name(name: &str) -> bool {
    name.starts_with(SANDBOX_CUSTOM_CLI_PREFIX)
        && [".exe", ".cmd"].iter().any(|ending| name.ends_with(ending))
}

/// The custom driver programs on `PATH`, by file name: sorted, each once, at most `MAX_DISCOVERED_SANDBOX_CLIS`.
///
/// A name is listed exactly as a `custom_cli` profile can store it in `cli_command`.
fn discover_custom_drivers(dirs: &[PathBuf]) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut budget = MAX_SCANNED_ENTRIES;
    'dirs: for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries {
            if budget == 0 {
                break 'dirs;
            }
            budget -= 1;
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // why: the cheap name test runs first, so only a handful of files are ever asked for their metadata
            if !has_driver_file_name(&name) || found.contains(&name) {
                continue;
            }
            let storable = validate_sandbox_cli_command(SandboxKind::CustomCli, &name)
                .is_ok_and(|checked| checked == name);
            if storable && is_program_file(&entry.path()) {
                found.insert(name);
            }
        }
    }
    found
        .into_iter()
        .take(MAX_DISCOVERED_SANDBOX_CLIS)
        .collect()
}

fn ready_hint(
    kind: SandboxKind,
    auth_env_var: &str,
    auth_env_present: bool,
    cli_installed: bool,
    discovered: usize,
) -> String {
    match kind {
        // why: boxd works from its own sign-in, so its program is what makes the host ready; a token without the program reaches nothing
        SandboxKind::Boxd => {
            if cli_installed {
                "boxd CLI found on PATH".to_string()
            } else {
                String::new()
            }
        }
        SandboxKind::CustomCli => match discovered {
            0 => String::new(),
            1 => "1 custom driver found on PATH".to_string(),
            n => format!("{n} custom drivers found on PATH"),
        },
        _ if auth_env_present => format!("{auth_env_var} detected in daemon env"),
        _ => String::new(),
    }
}

/// What the host already has for every kind of sandbox except `local`, read through `env`.
///
/// Touches the file system, so call it from a blocking thread.
#[must_use]
pub fn detect_providers(env: &HostEnvLookup) -> SandboxDetectResponse {
    let dirs = path_dirs(env);
    let providers = SandboxKind::ALL
        .into_iter()
        .filter(|kind| !kind.is_local())
        .map(|kind| {
            let auth_env_var = kind.default_auth_env_var().to_string();
            let auth_env_present = usable_env_value(env, &auth_env_var).is_some();
            let cli_binary = kind.detect_cli_binary();
            let cli_installed =
                cli_binary.is_some_and(|name| program_on_path(&dirs, name, kind.uses_cli()));
            let discovered_clis = if kind == SandboxKind::CustomCli {
                discover_custom_drivers(&dirs)
            } else {
                Vec::new()
            };
            let ready_hint = ready_hint(
                kind,
                &auth_env_var,
                auth_env_present,
                cli_installed,
                discovered_clis.len(),
            );
            SandboxProviderDetection {
                kind,
                auth_env_var,
                auth_env_present,
                cli_binary: cli_binary.map(str::to_string),
                cli_installed,
                discovered_clis,
                ready_hint,
            }
        })
        .collect();
    SandboxDetectResponse {
        providers,
        // why: which accounts are connected is the caller's to say, so the manager fills this in
        cli_logins: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env_of(vars: &[(&str, &str)]) -> HostEnvLookup {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(name, value)| ((*name).to_string(), OsString::from(*value)))
            .collect();
        Arc::new(move |name| vars.get(name).cloned())
    }

    fn of(found: &SandboxDetectResponse, kind: SandboxKind) -> &SandboxProviderDetection {
        found
            .providers
            .iter()
            .find(|p| p.kind == kind)
            .expect("every kind but local is reported")
    }

    #[test]
    fn every_kind_but_local_is_reported_once_and_an_empty_host_has_nothing() {
        let found = detect_providers(&env_of(&[]));
        let kinds: Vec<SandboxKind> = found.providers.iter().map(|p| p.kind).collect();
        let expected: Vec<SandboxKind> = SandboxKind::ALL
            .into_iter()
            .filter(|k| !k.is_local())
            .collect();
        assert_eq!(kinds, expected);
        for provider in &found.providers {
            assert_eq!(provider.auth_env_var, provider.kind.default_auth_env_var());
            assert!(!provider.auth_env_present, "{:?}", provider.kind);
            assert!(!provider.cli_installed, "{:?}", provider.kind);
            assert!(provider.discovered_clis.is_empty(), "{:?}", provider.kind);
            assert_eq!(provider.ready_hint, "", "{:?}", provider.kind);
        }
        assert_eq!(
            of(&found, SandboxKind::Boxd).cli_binary.as_deref(),
            Some("boxd")
        );
        assert_eq!(
            of(&found, SandboxKind::Boat).cli_binary.as_deref(),
            Some("boat")
        );
        assert_eq!(of(&found, SandboxKind::E2b).cli_binary, None);
    }

    #[test]
    fn a_variable_counts_only_when_it_holds_something_and_its_value_is_never_reported() {
        let secret = "boat_live_do_not_report_me";
        let found = detect_providers(&env_of(&[
            ("BOAT_API_KEY", secret),
            ("E2B_API_KEY", "   "),
            ("DAYTONA_API_KEY", ""),
            ("BOXD_TOKEN", "bxd_only_a_token"),
        ]));
        let boat = of(&found, SandboxKind::Boat);
        assert!(boat.auth_env_present);
        assert_eq!(boat.ready_hint, "BOAT_API_KEY detected in daemon env");
        assert!(!of(&found, SandboxKind::E2b).auth_env_present);
        assert!(!of(&found, SandboxKind::Daytona).auth_env_present);
        assert!(!of(&found, SandboxKind::FlySprites).auth_env_present);
        // A boxd token is seen, but without the boxd program the host is not ready for boxd.
        let boxd = of(&found, SandboxKind::Boxd);
        assert!(boxd.auth_env_present && !boxd.cli_installed);
        assert_eq!(boxd.ready_hint, "");
        let wire = serde_json::to_string(&found).expect("the reply serializes");
        assert!(!wire.contains(secret) && !wire.contains("bxd_only_a_token"));
    }

    #[cfg(unix)]
    #[test]
    fn a_value_that_is_not_text_is_not_a_usable_credential() {
        use std::os::unix::ffi::OsStringExt;
        let env: HostEnvLookup = Arc::new(|name| {
            (name == "BOAT_API_KEY").then(|| OsString::from_vec(vec![0x66, 0xff, 0xfe, 0x6f]))
        });
        assert!(!of(&detect_providers(&env), SandboxKind::Boat).auth_env_present);
        assert_eq!(usable_env_value(&env, "BOAT_API_KEY"), None);
        assert_eq!(usable_env_value(&env, ""), None);
    }

    #[cfg(unix)]
    mod on_unix {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        fn put(dir: &Path, name: &str, mode: u32) {
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 0\n").expect("the file is written");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
                .expect("the mode is set");
        }

        fn env_with_path(dirs: &[&Path]) -> HostEnvLookup {
            let joined = std::env::join_paths(dirs).expect("the folders join into a PATH");
            Arc::new(move |name| (name == "PATH").then(|| joined.clone()))
        }

        #[test]
        fn the_provider_programs_are_found_only_as_executable_files() {
            let bin = tempfile::tempdir().expect("a temp folder");
            let other = tempfile::tempdir().expect("a temp folder");
            put(bin.path(), "boxd", 0o755);
            // A file named like the program that cannot be started is not an install.
            put(other.path(), "boat", 0o644);
            let found = detect_providers(&env_with_path(&[bin.path(), other.path()]));
            let boxd = of(&found, SandboxKind::Boxd);
            assert!(boxd.cli_installed);
            assert_eq!(boxd.ready_hint, "boxd CLI found on PATH");
            let boat = of(&found, SandboxKind::Boat);
            assert!(!boat.cli_installed);
            assert_eq!(boat.ready_hint, "");
            // A folder named like the program is not one either.
            std::fs::create_dir(other.path().join("boxd")).expect("a folder");
            assert!(
                !of(
                    &detect_providers(&env_with_path(&[other.path()])),
                    SandboxKind::Boxd
                )
                .cli_installed
            );
        }

        #[test]
        fn custom_drivers_are_listed_sorted_once_and_only_when_a_profile_could_store_them() {
            let first = tempfile::tempdir().expect("a temp folder");
            let second = tempfile::tempdir().expect("a temp folder");
            put(first.path(), "helmroom-sandbox-zeta", 0o755);
            put(first.path(), "helmroom-sandbox-alpha", 0o700);
            put(second.path(), "helmroom-sandbox-alpha", 0o755);
            put(second.path(), "helmroom-sandbox-mid.sh", 0o755);
            // None of these may appear: no name after the prefix, a space, shell syntax, not executable, another prefix, a folder, a dangling link.
            put(first.path(), "helmroom-sandbox-", 0o755);
            put(first.path(), "helmroom-sandbox-my cloud", 0o755);
            put(first.path(), "helmroom-sandbox-a;b", 0o755);
            put(first.path(), "helmroom-sandbox-data", 0o644);
            put(first.path(), "helmroom-sandboxy", 0o755);
            put(first.path(), "other-helmroom-sandbox-x", 0o755);
            std::fs::create_dir(second.path().join("helmroom-sandbox-folder")).expect("a folder");
            std::os::unix::fs::symlink(
                second.path().join("gone"),
                second.path().join("helmroom-sandbox-dangling"),
            )
            .expect("a link");
            // A link to a real driver is a driver.
            std::os::unix::fs::symlink(
                first.path().join("helmroom-sandbox-zeta"),
                second.path().join("helmroom-sandbox-linked"),
            )
            .expect("a link");
            let found = detect_providers(&env_with_path(&[first.path(), second.path()]));
            let custom = of(&found, SandboxKind::CustomCli);
            assert_eq!(
                custom.discovered_clis,
                [
                    "helmroom-sandbox-alpha",
                    "helmroom-sandbox-linked",
                    "helmroom-sandbox-mid.sh",
                    "helmroom-sandbox-zeta"
                ]
            );
            assert_eq!(custom.ready_hint, "4 custom drivers found on PATH");
            for name in &custom.discovered_clis {
                assert_eq!(
                    validate_sandbox_cli_command(SandboxKind::CustomCli, name).ok(),
                    Some(name.clone())
                );
            }
            // No other kind lists drivers.
            assert!(
                found
                    .providers
                    .iter()
                    .filter(|p| p.kind != SandboxKind::CustomCli)
                    .all(|p| p.discovered_clis.is_empty())
            );
        }

        #[test]
        fn the_driver_list_stops_at_its_cap_and_keeps_the_first_names() {
            let bin = tempfile::tempdir().expect("a temp folder");
            for n in 0..MAX_DISCOVERED_SANDBOX_CLIS + 9 {
                put(bin.path(), &format!("helmroom-sandbox-d{n:03}"), 0o755);
            }
            let found = detect_providers(&env_with_path(&[bin.path()]));
            let custom = of(&found, SandboxKind::CustomCli);
            assert_eq!(custom.discovered_clis.len(), MAX_DISCOVERED_SANDBOX_CLIS);
            assert_eq!(custom.discovered_clis[0], "helmroom-sandbox-d000");
            assert_eq!(
                custom.discovered_clis[MAX_DISCOVERED_SANDBOX_CLIS - 1],
                format!("helmroom-sandbox-d{:03}", MAX_DISCOVERED_SANDBOX_CLIS - 1)
            );
            assert_eq!(
                custom.ready_hint,
                format!("{MAX_DISCOVERED_SANDBOX_CLIS} custom drivers found on PATH")
            );
        }

        #[test]
        fn relative_and_missing_path_entries_are_skipped() {
            let bin = tempfile::tempdir().expect("a temp folder");
            put(bin.path(), "helmroom-sandbox-one", 0o755);
            let mut raw = OsString::from("relative/bin:");
            raw.push(bin.path().join("missing"));
            raw.push("::");
            raw.push(bin.path());
            let env: HostEnvLookup = Arc::new(move |name| (name == "PATH").then(|| raw.clone()));
            let found = detect_providers(&env);
            let custom = of(&found, SandboxKind::CustomCli);
            assert_eq!(custom.discovered_clis, ["helmroom-sandbox-one"]);
            assert_eq!(custom.ready_hint, "1 custom driver found on PATH");
        }
    }
}
