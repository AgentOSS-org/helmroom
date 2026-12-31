//! What is on this computer: which AI coding tools are installed and whether somebody signed in to them.
//!
//! Nothing here starts a program or uses the network, so the card and the setup screen stay instant and work offline.

use std::path::{Path, PathBuf};

use helmroom_core::platform::user_home_dir;
use helmroom_core::provider::ProviderPlan;

/// One AI coding tool that Helmroom can run, and what was found of it here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tool {
    pub plan: ProviderPlan,
    pub program: Option<PathBuf>,
    pub is_signed_in: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Readiness {
    Ready,
    NeedsSignIn,
    Missing,
}

impl Tool {
    pub fn readiness(&self) -> Readiness {
        match (&self.program, self.is_signed_in) {
            (Some(_), true) => Readiness::Ready,
            (Some(_), false) => Readiness::NeedsSignIn,
            (None, _) => Readiness::Missing,
        }
    }
}

/// The command that signs a person in to the tool of `plan`.
pub(crate) const fn sign_in_command(plan: ProviderPlan) -> &'static str {
    match plan {
        ProviderPlan::Claude => "claude auth login",
        ProviderPlan::Codex => "codex login",
        ProviderPlan::Gemini => "agy login",
        ProviderPlan::Grok => "grok login",
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo => "opencode auth login",
        ProviderPlan::OpenRouter => "pi auth login",
    }
}

pub(crate) fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    ["exe", "cmd", "bat"]
        .into_iter()
        .any(|end| path.with_extension(end).is_file())
}

/// `PATH`, then the folders where the tools' own installers put them.
// why: the daemon looks in the same folders (`cli_search_dirs` in the supervisor), so the card shows the crew that Helmroom will find, also when a fresh shell has not picked up a new PATH yet
pub(crate) fn search_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    if let Some(home) = user_home_dir() {
        folders.extend(
            [
                ".grok/bin",
                ".local/bin",
                ".npm-global/bin",
                ".bun/bin",
                ".opencode/bin",
                ".cargo/bin",
                ".volta/bin",
                ".local/share/pnpm",
                ".yarn/bin",
                ".asdf/shims",
                ".local/share/mise/shims",
                ".nix-profile/bin",
            ]
            .map(|folder| home.join(folder)),
        );
        if cfg!(target_os = "macos") {
            folders.push(home.join("Library/pnpm"));
        }
        if cfg!(windows) {
            folders.extend(
                [
                    "AppData/Roaming/npm",
                    "AppData/Local/pnpm",
                    "AppData/Local/Volta/bin",
                    "AppData/Local/Microsoft/WinGet/Links",
                    "scoop/shims",
                ]
                .map(|folder| home.join(folder)),
            );
        }
    }
    folders
}

/// Where the program of `plan` is, if it is in one of `folders`.
fn program_in(folders: &[PathBuf], plan: ProviderPlan) -> Option<PathBuf> {
    folders
        .iter()
        .map(|folder| folder.join(plan.binary_name()))
        .find(|path| is_program(path))
}

/// The plans whose tool is installed, one per program.
// why: OpenCode and OpenCode Go are two plans of one program, and a crew counts programs
pub(crate) fn installed(folders: &[PathBuf]) -> Vec<ProviderPlan> {
    tools(folders, None, &|_| None)
        .into_iter()
        .filter(|tool| tool.program.is_some())
        .map(|tool| tool.plan)
        .collect()
}

/// Every tool Helmroom can run, one per program, in the order of the plans.
pub(crate) fn tools(
    folders: &[PathBuf],
    home: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Vec<Tool> {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for plan in ProviderPlan::ALL {
        if seen.contains(&plan.binary_name()) {
            continue;
        }
        seen.push(plan.binary_name());
        found.push(Tool {
            plan,
            program: program_in(folders, plan),
            is_signed_in: home.is_some_and(|home| is_signed_in(plan, home, env)),
        });
    }
    found
}

/// The tools on this computer.
pub(crate) fn tools_here() -> Vec<Tool> {
    let env = |name: &str| std::env::var(name).ok();
    tools(&search_folders(), user_home_dir().as_deref(), &env)
}

/// Whether a sign-in of the tool is stored on this computer.
// why: these are the files the tools write when somebody signs in, and the keys they read from the environment. A tool that keeps its sign-in elsewhere reads as "sign in", which `helmroom doctor` then corrects against the live daemon
fn is_signed_in(plan: ProviderPlan, home: &Path, env: &dyn Fn(&str) -> Option<String>) -> bool {
    let set = |name: &str| env(name).filter(|value| !value.trim().is_empty());
    let has_key = |names: &[&str]| names.iter().any(|name| set(name).is_some());
    let folder =
        |name: &str, usual: &str| set(name).map_or_else(|| home.join(usual), PathBuf::from);
    match plan {
        ProviderPlan::Claude => {
            let own = folder("CLAUDE_CONFIG_DIR", ".claude");
            // why: on macOS the token is in the keychain, and the account file is what says that somebody signed in
            let account = match set("CLAUDE_CONFIG_DIR") {
                Some(dir) => PathBuf::from(dir).join(".claude.json"),
                None => home.join(".claude.json"),
            };
            own.join(".credentials.json").is_file()
                || names_an_account(&account)
                || has_key(&["ANTHROPIC_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"])
        }
        ProviderPlan::Codex => {
            folder("CODEX_HOME", ".codex").join("auth.json").is_file()
                || has_key(&["OPENAI_API_KEY"])
        }
        ProviderPlan::Gemini => home
            .join(".gemini/antigravity-cli/antigravity-oauth-token-unified")
            .is_file(),
        ProviderPlan::Grok => home.join(".grok/auth.json").is_file(),
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo => {
            folder("XDG_DATA_HOME", ".local/share")
                .join("opencode/auth.json")
                .is_file()
        }
        ProviderPlan::OpenRouter => {
            folder("PI_CODING_AGENT_DIR", ".pi/agent")
                .join("auth.json")
                .is_file()
                || has_key(&["OPENROUTER_API_KEY"])
        }
    }
}

/// Whether Claude Code's settings file holds a signed-in account.
fn names_an_account(file: &Path) -> bool {
    // why: this file also keeps the history of every project, so it is searched for one key instead of parsed, and a file of unusual size is left alone
    const LARGEST: u64 = 64 * 1024 * 1024;
    file.metadata().is_ok_and(|m| m.len() <= LARGEST)
        && std::fs::read_to_string(file).is_ok_and(|text| text.contains("\"oauthAccount\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::io::Result<PathBuf> {
        let folder =
            std::env::temp_dir().join(format!("helmroom-scan-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    #[cfg(unix)]
    #[test]
    fn only_a_program_counts_as_a_tool() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let folder = folder("programs")?;
        for (name, mode) in [("claude", 0o755), ("codex", 0o644), ("opencode", 0o755)] {
            std::fs::write(folder.join(name), "")?;
            std::fs::set_permissions(folder.join(name), PermissionsExt::from_mode(mode))?;
        }
        let names: Vec<_> = installed(std::slice::from_ref(&folder))
            .into_iter()
            .map(ProviderPlan::display_name)
            .collect();
        std::fs::remove_dir_all(&folder)?;
        assert_eq!(names, ["Claude", "OpenCode"]);
        Ok(())
    }

    #[test]
    fn every_program_is_listed_once_and_nothing_is_found_in_an_empty_home() -> std::io::Result<()> {
        let home = folder("empty")?;
        let found = tools(&[], Some(&home), &|_| None);
        std::fs::remove_dir_all(&home)?;
        let names: Vec<_> = found.iter().map(|t| t.plan.display_name()).collect();
        assert_eq!(
            names,
            [
                "Claude",
                "Codex",
                "Gemini",
                "Grok",
                "OpenCode",
                "OpenRouter"
            ]
        );
        assert!(found.iter().all(|t| t.readiness() == Readiness::Missing));
        assert!(found.iter().all(|t| !t.is_signed_in));
        Ok(())
    }

    #[test]
    fn a_sign_in_is_read_from_the_files_the_tools_write() -> std::io::Result<()> {
        let home = folder("signed-in")?;
        for file in [
            ".claude/.credentials.json",
            ".codex/auth.json",
            ".gemini/antigravity-cli/antigravity-oauth-token-unified",
            ".grok/auth.json",
            ".local/share/opencode/auth.json",
            ".pi/agent/auth.json",
        ] {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap_or(&home))?;
            std::fs::write(path, "{}")?;
        }
        let found = tools(&[], Some(&home), &|_| None);
        assert!(found.iter().all(|t| t.is_signed_in), "{found:?}");
        // why: without the program a sign-in is worth nothing, so the tool still reads as missing
        assert!(found.iter().all(|t| t.readiness() == Readiness::Missing));
        std::fs::remove_dir_all(&home)?;
        Ok(())
    }

    #[test]
    fn a_key_in_the_environment_and_a_keychain_account_count_as_signed_in() -> std::io::Result<()> {
        let home = folder("keys")?;
        let signed_in = |env: &dyn Fn(&str) -> Option<String>| -> Vec<&'static str> {
            tools(&[], Some(&home), env)
                .into_iter()
                .filter(|t| t.is_signed_in)
                .map(|t| t.plan.display_name())
                .collect()
        };
        assert!(signed_in(&|_| None).is_empty());
        assert!(signed_in(&|name| (name == "OPENAI_API_KEY").then(|| "  ".to_string())).is_empty());
        assert_eq!(
            signed_in(&|name| (name == "OPENAI_API_KEY").then(|| "sk-test".to_string())),
            ["Codex"]
        );
        std::fs::write(home.join(".claude.json"), r#"{"oauthAccount":{}}"#)?;
        assert_eq!(signed_in(&|_| None), ["Claude"]);

        let moved = home.join("elsewhere");
        std::fs::create_dir_all(&moved)?;
        let moved_to = moved.display().to_string();
        let env = move |name: &str| (name == "CLAUDE_CONFIG_DIR").then(|| moved_to.clone());
        assert!(
            signed_in(&env).is_empty(),
            "the moved folder has no account"
        );
        std::fs::write(moved.join(".credentials.json"), "{}")?;
        assert_eq!(signed_in(&env), ["Claude"]);
        std::fs::remove_dir_all(&home)?;
        Ok(())
    }

    #[test]
    fn every_tool_names_its_own_sign_in_command() {
        for plan in ProviderPlan::ALL {
            let command = sign_in_command(plan);
            assert!(
                command.starts_with(plan.binary_name()),
                "{command} for {plan:?}"
            );
        }
    }
}
