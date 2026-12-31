//! Finds and reads the local CLI login of an agent's account, for copying into a sandbox VM whose profile opts in.
// why: a subscription seat signed in with `codex login`, `claude` or `grok` keeps its login in one file under the user's home, which a VM does not have; copying that one file lets the seat work there without a second sign-in. This module only reads, and only the exact file names listed below: it never writes on the host, never lists a login folder, and what it hands back is wiped from memory when dropped.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::{
    SANDBOX_CLI_LOGIN_PROVIDERS, SandboxCliLoginAccount, SandboxCliLoginState,
    SandboxCliLoginStatus,
};
use helmroom_core::{CaptainError, ErrorCode};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// The only provider credentials that may enter a guest as variables: ones an account supplies explicitly.
// why: folders such as `CLAUDE_CONFIG_DIR` or `CODEX_HOME` point at login state on the host; they never enter a guest, and the login file in them does only when the profile opts in to CLI login sync
pub const GUEST_CREDENTIAL_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "XAI_API_KEY",
    "OPENCODE_API_KEY",
    "OPENCODE_WORKSPACE_ID",
    "OPENROUTER_API_KEY",
];

/// The most bytes one login file may hold. A real one is a few kilobytes.
pub const MAX_LOGIN_FILE_BYTES: u64 = 256 * 1024;
/// The most bytes of a wrapper script that are read to learn which folder it points its CLI at.
const MAX_WRAPPER_SCRIPT_BYTES: usize = 64 * 1024;
/// How many programs are followed from the one a turn starts to the provider's CLI.
const MAX_WRAPPER_HOPS: usize = 6;
/// The shortest quoted piece of a login file that is taken out of an error message.
const MIN_SCRUBBED_PIECE: usize = 16;
/// What stands in an error message for a piece of a login file.
const SCRUBBED: &str = "[login removed]";

/// One file of a provider's login: its exact name on the host and its place under the guest user's home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginFileSpec {
    pub host_name: &'static str,
    pub guest_rel: &'static str,
    /// False for a file the CLI works without. It is copied when the host has it.
    pub required: bool,
}

/// The only files that are ever copied, per provider. Nothing else in a login folder is opened.
#[must_use]
pub const fn login_files(provider: ProviderPlan) -> &'static [LoginFileSpec] {
    match provider {
        ProviderPlan::Codex => &[LoginFileSpec {
            host_name: "auth.json",
            guest_rel: ".codex/auth.json",
            required: true,
        }],
        ProviderPlan::Claude => &[LoginFileSpec {
            host_name: ".credentials.json",
            guest_rel: ".claude/.credentials.json",
            required: true,
        }],
        ProviderPlan::Grok => &[LoginFileSpec {
            host_name: "auth.json",
            guest_rel: ".grok/auth.json",
            required: true,
        }],
        ProviderPlan::Gemini => &[
            LoginFileSpec {
                host_name: "oauth_creds.json",
                guest_rel: ".gemini/oauth_creds.json",
                required: true,
            },
            LoginFileSpec {
                host_name: "google_accounts.json",
                guest_rel: ".gemini/google_accounts.json",
                required: false,
            },
        ],
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo | ProviderPlan::OpenRouter => &[],
    }
}

/// The file login sync writes beside a login it copied into a guest. It holds the id of the account the login belongs to.
// why: it tells a login Helmroom put there from one the VM came with, which is never touched, and whose login it is, so a turn of another account never runs on it
pub const LOGIN_MARKER_NAME: &str = ".helmroom-login-sync";
/// The folder inside a guest's login folder where login files arrive before they are moved into place.
pub const LOGIN_STAGE_NAME: &str = ".helmroom-login-incoming";

/// True when a path relative to any folder is the place of a login file under a home folder, or belongs to what login sync keeps beside one.
// why: the workspace sync asks this, so a login never travels with the workspace in either direction, wherever a profile puts its folders
#[must_use]
pub fn is_login_path(rel: &str) -> bool {
    let ends_in = |place: &str| {
        rel == place
            || rel
                .strip_suffix(place)
                .is_some_and(|before| before.ends_with('/'))
    };
    ProviderPlan::ALL
        .into_iter()
        .flat_map(login_files)
        .any(|spec| ends_in(spec.guest_rel))
        || rel
            .split('/')
            .any(|part| part == LOGIN_MARKER_NAME || part == LOGIN_STAGE_NAME)
}

/// The login folder of a provider's CLI, under a user's home on the host and in a guest alike.
#[must_use]
pub const fn login_dir_name(provider: ProviderPlan) -> Option<&'static str> {
    match provider {
        ProviderPlan::Codex => Some(".codex"),
        ProviderPlan::Claude => Some(".claude"),
        ProviderPlan::Grok => Some(".grok"),
        ProviderPlan::Gemini => Some(".gemini"),
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo | ProviderPlan::OpenRouter => None,
    }
}

/// The variable a provider's CLI reads the place of its login folder from.
#[must_use]
pub const fn home_variable(provider: ProviderPlan) -> Option<&'static str> {
    match provider {
        ProviderPlan::Codex => Some("CODEX_HOME"),
        ProviderPlan::Claude => Some("CLAUDE_CONFIG_DIR"),
        ProviderPlan::Grok => Some("GROK_HOME"),
        ProviderPlan::Gemini => Some("GEMINI_CLI_HOME"),
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo | ProviderPlan::OpenRouter => None,
    }
}

/// The login folder a value of [`home_variable`] stands for.
// why: `GEMINI_CLI_HOME` replaces the home folder, so the login sits one level below it; the others name the login folder itself
fn dir_for_variable_value(provider: ProviderPlan, value: &Path) -> PathBuf {
    match provider {
        ProviderPlan::Gemini => value.join(".gemini"),
        _ => value.to_path_buf(),
    }
}

/// What is known, before a turn runs, about where an account's CLI keeps its login on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginSeat {
    pub provider: ProviderPlan,
    /// What the daemon sets [`home_variable`] to for this account, when it sets it.
    pub explicit_dir: Option<PathBuf>,
    /// The program a turn of this account starts. A shell wrapper may point the CLI at a folder of its own.
    pub program: Option<PathBuf>,
    /// The folders, in order, in which that program finds another program it names without a path.
    pub search_path: Vec<PathBuf>,
}

/// Why a login is not copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginIssue {
    /// The provider's CLI has no login file.
    NoLoginFile,
    /// The account keeps no login file where its CLI looks for one.
    NotFound {
        file: &'static str,
    },
    /// The login lives in a daemon on this machine, not in a file.
    LocalDaemonOnly,
    /// The program the account runs decides the login folder when it runs.
    WrapperDecides {
        wrapper: String,
    },
    /// The folder set for the account is not an absolute path.
    FolderNotAbsolute,
    /// The daemon does not know its own home folder.
    NoHostHome,
    TooLarge {
        file: &'static str,
    },
    /// The file is a link to somewhere outside the login folder.
    LeavesFolder {
        file: &'static str,
    },
    NotAFile {
        file: &'static str,
    },
    Unreadable {
        file: &'static str,
        kind: std::io::ErrorKind,
    },
    /// The file changed between being checked and being read.
    Changed {
        file: &'static str,
    },
}

impl LoginIssue {
    #[must_use]
    pub const fn state(&self) -> SandboxCliLoginState {
        match self {
            Self::NoLoginFile | Self::NotFound { .. } => SandboxCliLoginState::NotFound,
            Self::LocalDaemonOnly => SandboxCliLoginState::LocalDaemonOnly,
            Self::WrapperDecides { .. } | Self::FolderNotAbsolute | Self::NoHostHome => {
                SandboxCliLoginState::Unresolved
            }
            Self::TooLarge { .. }
            | Self::LeavesFolder { .. }
            | Self::NotAFile { .. }
            | Self::Unreadable { .. }
            | Self::Changed { .. } => SandboxCliLoginState::Blocked,
        }
    }

    /// True when a login file exists, even though it is not copied.
    #[must_use]
    pub const fn found_a_file(&self) -> bool {
        matches!(self.state(), SandboxCliLoginState::Blocked)
    }

    /// True when a turn must not start, because the profile asks for a login that cannot be copied safely.
    ///
    /// A login that simply is not there does not stop a turn: the VM may hold one of its own.
    #[must_use]
    pub const fn stops_turn(&self) -> bool {
        !matches!(
            self,
            Self::NoLoginFile | Self::NotFound { .. } | Self::LocalDaemonOnly
        )
    }

    /// Why nothing is copied, in words a console can show as they are. No path and no content is part of it.
    #[must_use]
    pub fn reason(&self, provider: ProviderPlan) -> String {
        let name = provider.display_name();
        match self {
            Self::NoLoginFile => format!("{name} has no CLI login file that could be copied."),
            Self::NotFound { file } => not_found_reason(
                provider,
                file,
                &format!("this {name} account keeps its login"),
            ),
            Self::LocalDaemonOnly => {
                "Antigravity (agy) uses a local daemon and cannot be synced as a standalone auth file."
                    .to_string()
            }
            Self::WrapperDecides { wrapper } => format!(
                "`{wrapper}` may pick the {name} login folder when it runs, so which login to copy cannot be told from here."
            ),
            Self::FolderNotAbsolute => format!(
                "The Config dir of this {name} account is not an absolute path, so its login cannot be found from here."
            ),
            Self::NoHostHome => format!(
                "Helmroom could not tell its own home folder, so it cannot find the {name} login."
            ),
            Self::TooLarge { file } => format!(
                "`{file}` is larger than {} KiB, which no {name} login is, so it is not copied.",
                MAX_LOGIN_FILE_BYTES / 1024
            ),
            Self::LeavesFolder { file } => format!(
                "`{file}` is a link to a file outside the {name} login folder, so it is not copied."
            ),
            Self::NotAFile { file } => {
                format!("`{file}` is not a regular file, so it is not copied.")
            }
            Self::Unreadable { file, kind } => {
                format!("`{file}` could not be read ({kind}).")
            }
            Self::Changed { file } => {
                format!("`{file}` changed while it was being read.")
            }
        }
    }

    /// The same for a provider with no connected account, where there is no "this account" to speak of.
    #[must_use]
    pub fn reason_without_account(&self, provider: ProviderPlan) -> String {
        match self {
            Self::NotFound { file } => not_found_reason(
                provider,
                file,
                &format!("{} keeps its login", provider.display_name()),
            ),
            _ => self.reason(provider),
        }
    }

    /// What someone can do about it when the provider has no connected account.
    #[must_use]
    pub fn fix_without_account(&self, provider: ProviderPlan) -> String {
        let name = provider.display_name();
        match self {
            Self::WrapperDecides { wrapper } if provider != ProviderPlan::Gemini => format!(
                "Connect a {name} account in Settings -> Plans & Usage and set its Config dir to the folder `{wrapper}` uses, or turn CLI login sync off for {name} on the sandbox profile."
            ),
            _ => self.fix(provider),
        }
    }

    /// What someone can do about it.
    #[must_use]
    pub fn fix(&self, provider: ProviderPlan) -> String {
        let name = provider.display_name();
        match self {
            Self::NoLoginFile => {
                "Run this agent on this machine, or use an account with a token that can be passed into a VM."
                    .to_string()
            }
            // why: Helmroom takes no Gemini key, so there is no token account to send anyone to
            Self::LocalDaemonOnly => {
                "Run this agent on this machine, or use a VM image where `agy` is already signed in."
                    .to_string()
            }
            Self::NotFound { .. } => format!(
                "Sign in to {name} on this machine, or add an account with a token that can be passed into a VM."
            ),
            // why: a turn hands a Gemini account's program no folder, so there is no setting that would settle it
            Self::WrapperDecides { .. } if provider == ProviderPlan::Gemini => format!(
                "Turn CLI login sync off for {name} on the sandbox profile, or run this agent on this machine."
            ),
            Self::WrapperDecides { wrapper } => format!(
                "Set the Config dir of this {name} account in Settings -> Plans & Usage to the folder `{wrapper}` uses, or turn CLI login sync off for {name} on the sandbox profile."
            ),
            Self::FolderNotAbsolute => format!(
                "Set an absolute Config dir for this {name} account in Settings -> Plans & Usage, or turn CLI login sync off for {name} on the sandbox profile."
            ),
            Self::NoHostHome => {
                "Start Helmroom with HOME set, or set the account's Config dir in Settings -> Plans & Usage."
                    .to_string()
            }
            Self::TooLarge { .. } | Self::LeavesFolder { .. } | Self::NotAFile { .. } => format!(
                "Sign in to {name} again on this machine so it writes a fresh login file, or turn CLI login sync off for {name} on the sandbox profile."
            ),
            Self::Unreadable { .. } => {
                "Check that the user Helmroom runs as may read the file, then send your message again."
                    .to_string()
            }
            Self::Changed { .. } => "Send your message again.".to_string(),
        }
    }

    /// The error a turn ends with when this issue stops it.
    #[must_use]
    pub fn to_error(&self, provider: ProviderPlan) -> CaptainError {
        CaptainError::new(
            ErrorCode::Conflict,
            self.reason(provider),
            self.fix(provider),
        )
    }

    /// How a console reports it.
    #[must_use]
    pub fn status(&self, provider: ProviderPlan) -> SandboxCliLoginStatus {
        SandboxCliLoginStatus {
            available: self.found_a_file(),
            syncable: false,
            state: self.state(),
            reason: self.reason(provider),
            fix: self.fix(provider),
            accounts: Vec::new(),
        }
    }
}

/// One login file, read and ready to be written in a guest. Its bytes are wiped when it is dropped.
pub struct LoginFile {
    pub guest_rel: &'static str,
    pub bytes: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for LoginFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // why: the bytes are a credential, so only their number is ever printed
        f.debug_struct("LoginFile")
            .field("guest_rel", &self.guest_rel)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// The login of one account, read from this machine.
pub struct LoginBundle {
    pub provider: ProviderPlan,
    pub files: Vec<LoginFile>,
    /// Optional files the host does not have, by their place under the guest user's home.
    // why: one left in the guest by another account of the same provider would no longer match the login beside it
    pub absent: Vec<&'static str>,
    /// SHA-256 over every file's place and content, which tells an unchanged login from a new one.
    pub digest: [u8; 32],
}

impl std::fmt::Debug for LoginBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginBundle")
            .field("provider", &self.provider)
            .field("files", &self.files)
            .field("absent", &self.absent)
            .finish_non_exhaustive()
    }
}

impl LoginBundle {
    /// `text` with every piece of these files taken out of it: any run of [`MIN_SCRUBBED_PIECE`] bytes or more that it shares with a file, or with a file written as base64.
    // why: a provider's answer to a failed write may quote what it was sent, whole or cut off anywhere, and that must reach neither a chat room nor a log
    #[must_use]
    pub fn scrub(&self, text: &str) -> String {
        let mut shared = vec![false; text.len()];
        for file in &self.files {
            mark_shared(text, &file.bytes, false, &mut shared);
            for engine in [
                base64::engine::general_purpose::STANDARD,
                base64::engine::general_purpose::URL_SAFE,
            ] {
                let encoded = Zeroizing::new(engine.encode(&file.bytes[..]));
                mark_shared(text, encoded.as_bytes(), true, &mut shared);
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut in_run = false;
        for (at, c) in text.char_indices() {
            // why: a run that begins or ends inside a character takes the whole character with it
            if shared[at..at + c.len_utf8()].contains(&true) {
                if !in_run {
                    out.push_str(SCRUBBED);
                }
                in_run = true;
            } else {
                out.push(c);
                in_run = false;
            }
        }
        out
    }
}

/// A number for every run of [`MIN_SCRUBBED_PIECE`] bytes in `bytes`, in order. Equal runs give equal numbers.
fn window_hashes(bytes: &[u8]) -> impl Iterator<Item = u64> + '_ {
    const BASE: u64 = 0x0100_0000_01b3;
    let width = MIN_SCRUBBED_PIECE;
    let top = (1..width).fold(1u64, |power, _| power.wrapping_mul(BASE));
    let mut hash = 0u64;
    (0..bytes.len()).filter_map(move |index| {
        if index >= width {
            hash = hash.wrapping_sub((u64::from(bytes[index - width]) + 1).wrapping_mul(top));
        }
        hash = hash
            .wrapping_mul(BASE)
            .wrapping_add(u64::from(bytes[index]) + 1);
        (index + 1 >= width).then_some(hash)
    })
}

/// Marks every byte of `text` that lies in a run of [`MIN_SCRUBBED_PIECE`] bytes or more which `secret` holds too.
///
/// For `encoded` text a marked run grows over the base64 characters around it, so the rest of a quoted encoding goes with the part that was recognised.
// why: the runs of the secret are kept as numbers only, so no second copy of a login is made to compare against; two different runs giving the same number would take out a harmless piece of the message, never leave a piece of the login in
fn mark_shared(text: &str, secret: &[u8], encoded: bool, shared: &mut [bool]) {
    let width = MIN_SCRUBBED_PIECE;
    let hay = text.as_bytes();
    if secret.len() < width || hay.len() < width {
        return;
    }
    let mut known: Vec<u64> = window_hashes(secret).collect();
    known.sort_unstable();
    known.dedup();
    let mut marks = vec![false; hay.len()];
    for (at, hash) in window_hashes(hay).enumerate() {
        if known.binary_search(&hash).is_ok() {
            marks[at..at + width].fill(true);
        }
    }
    if encoded {
        let in_alphabet = |byte: u8| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'-' | b'_')
        };
        for at in 1..hay.len() {
            if marks[at - 1] && in_alphabet(hay[at]) {
                marks[at] = true;
            }
        }
        for at in (0..hay.len().saturating_sub(1)).rev() {
            if marks[at + 1] && in_alphabet(hay[at]) {
                marks[at] = true;
            }
        }
    }
    for (mark, slot) in marks.iter().zip(shared.iter_mut()) {
        *slot |= *mark;
    }
}

/// What the program a turn starts leaves in the variable its CLI reads the login folder from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum WrapperHome {
    /// The CLI starts with the variable unset, so it uses its usual folder.
    Unset,
    /// The CLI starts with the variable set to this one value.
    Sets(String),
    /// What the CLI starts with is only known when the program runs.
    Decides,
}

/// Shell words that change what runs next or what a variable holds, in ways this module does not follow.
const UNFOLLOWED_SHELL_WORDS: &[&str] = &[
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "case",
    "esac",
    "for",
    "while",
    "until",
    "do",
    "done",
    "function",
    "select",
    "time",
    "coproc",
    "{",
    "}",
    "[[",
    "!",
    "eval",
    "source",
    ".",
    "unset",
    "read",
    "readarray",
    "mapfile",
    "getopts",
    "let",
    "trap",
    "exit",
    "return",
    "break",
    "continue",
    "alias",
    "printf",
    "readonly",
    "declare",
    "typeset",
    "local",
    "builtin",
    "command",
    "hash",
    "enable",
    "shopt",
];

/// The variables a CLI's usual login folder hangs on.
const HOME_VARIABLES: &[&str] = &["HOME", "USERPROFILE", "XDG_CONFIG_HOME"];

/// Programs that start a command as another user, in another place, or with variables that are not in the text that names them.
// why: a launcher that hands the CLI to one of these runs it with a home folder or a login folder that cannot be read from the launcher. No such list is complete; this one names the ones in common use
const ENVIRONMENT_RUNNERS: &[&str] = &[
    "sudo",
    "su",
    "doas",
    "runuser",
    "setpriv",
    "pkexec",
    "chroot",
    "docker",
    "podman",
    "nerdctl",
    "ssh",
    "firejail",
    "bwrap",
    "sandbox-exec",
    "flatpak",
    "toolbox",
    "distrobox",
    "wsl",
    "systemd-run",
    "direnv",
    "dotenv",
    "dotenvx",
    "envdir",
    "envchain",
    "envconsul",
    "chamber",
    "aws-vault",
    "op",
    "doppler",
    "infisical",
    "sops",
    "teller",
];

/// The ones among [`ENVIRONMENT_RUNNERS`] whose name in a launcher means that it may start its command as another user, wherever the name stands.
// why: a launcher often keeps such a program in a variable, as in `RUN="${RUN_AS:-sudo}"`, and starts it from there
const USER_SWITCHERS: &[&str] = &["sudo", "doas", "runuser", "pkexec"];

/// True when `line` holds `word` with no letter, digit or `_` on either side of it.
fn holds_word(line: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(found) = line[from..].find(word) {
        let at = from + found;
        let end = at + word.len();
        from = end;
        if !line[..at].chars().next_back().is_some_and(is_name_char)
            && !line[end..].chars().next().is_some_and(is_name_char)
        {
            return true;
        }
    }
    false
}

/// True when `file_name` is how one of [`ENVIRONMENT_RUNNERS`] is named, on any platform.
fn is_environment_runner(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    ENVIRONMENT_RUNNERS.contains(&lower.strip_suffix(".exe").unwrap_or(&lower))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// True when `word` is nothing but the name of a variable.
fn is_plain_name(word: &str) -> bool {
    let mut chars = word.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(is_name_char)
}

/// Splits a shell script into commands and their words, quotes kept. `None` for anything beyond plain commands.
fn lex_shell(script: &str) -> Option<Vec<Vec<String>>> {
    let mut commands: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = script.chars().peekable();
    let end_word = |word: &mut String, in_word: &mut bool, words: &mut Vec<String>| {
        if *in_word {
            words.push(std::mem::take(word));
            *in_word = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                word.push(c);
                loop {
                    let next = chars.next()?;
                    word.push(next);
                    if next == '\'' {
                        break;
                    }
                }
            }
            '"' => {
                in_word = true;
                word.push(c);
                loop {
                    let next = chars.next()?;
                    word.push(next);
                    if next == '\\' {
                        word.push(chars.next()?);
                    } else if next == '"' {
                        break;
                    }
                }
            }
            '\\' => match chars.next()? {
                '\n' => {}
                next => {
                    in_word = true;
                    word.push('\\');
                    word.push(next);
                }
            },
            '#' if !in_word => {
                while chars.peek().is_some_and(|next| *next != '\n') {
                    chars.next();
                }
            }
            ' ' | '\t' | '\r' => end_word(&mut word, &mut in_word, &mut words),
            '\n' | ';' => {
                end_word(&mut word, &mut in_word, &mut words);
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            '&' | '|' | '(' | ')' | '`' => return None,
            '<' if chars.peek() == Some(&'<') => return None,
            _ => {
                in_word = true;
                word.push(c);
            }
        }
    }
    end_word(&mut word, &mut in_word, &mut words);
    if !words.is_empty() {
        commands.push(words);
    }
    Some(commands)
}

/// `NAME=value` as a shell reads a word, when the word is one.
fn as_assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    is_plain_name(name).then_some((name, value))
}

/// The index of the `}` that closes a `${` whose text starts at `text`.
fn closing_brace(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return Some(index),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether a shell replaces a `~` at the start of a word with the home folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tilde {
    /// An assignment of its own, or the name of a program: every shell replaces it.
    Replaced,
    /// An argument that looks like an assignment, as `export` and `env` take them: only some shells replace it, so the value is not known.
    NotKnown,
}

/// The text a shell gives a word, when nothing but the home folder and the variable's own value is needed to know it.
fn static_value(
    raw: &str,
    variable: &str,
    previous: Option<&str>,
    home: Option<&Path>,
    tilde: Tilde,
    depth: u8,
) -> Option<String> {
    if depth > 2 {
        return None;
    }
    let home_text = || home.and_then(Path::to_str).map(str::to_string);
    // why: outside double quotes a shell splits what it filled in at blanks and matches it against file names, so only text without either stays what it was
    let stays_whole = |text: &str, in_double: bool| {
        in_double
            || !text.contains(|c: char| c.is_whitespace() || matches!(c, '*' | '?' | '[' | '\\'))
    };
    let mut out = String::new();
    let mut rest = raw;
    let mut in_double = false;
    let mut at_start = true;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '\'' if !in_double => {
                let end = after.find('\'')?;
                out.push_str(&after[..end]);
                rest = &after[end + 1..];
            }
            '"' => {
                in_double = !in_double;
                rest = after;
            }
            '\\' | '`' => return None,
            // why: braces, file-name patterns and redirections make one word into something else, which is not followed
            '{' | '}' | '*' | '?' | '[' | '<' | '>' if !in_double => return None,
            '~' if at_start && !in_double && (after.is_empty() || after.starts_with('/')) => {
                if tilde == Tilde::NotKnown {
                    return None;
                }
                let home = home_text()?;
                if !stays_whole(&home, false) {
                    return None;
                }
                out.push_str(&home);
                rest = after;
            }
            '$' => {
                let (expr, tail) = match after.strip_prefix('{') {
                    Some(braced) => {
                        let close = closing_brace(braced)?;
                        (&braced[..close], &braced[close + 1..])
                    }
                    None => {
                        let len = after
                            .find(|next: char| !is_name_char(next))
                            .unwrap_or(after.len());
                        (&after[..len], &after[len..])
                    }
                };
                // `${NAME:-fallback}` and `${NAME-fallback}`: the fallback, and whether an empty value takes it too.
                let fallback = expr.strip_prefix(variable).and_then(|more| {
                    more.strip_prefix(":-")
                        .map(|text| (text, true))
                        .or_else(|| more.strip_prefix('-').map(|text| (text, false)))
                });
                let filled = if expr == "HOME" {
                    home_text()?
                } else if expr == variable {
                    previous?.to_string()
                } else {
                    let (text, also_when_empty) = fallback?;
                    match previous {
                        Some(set) if !(also_when_empty && set.is_empty()) => set.to_string(),
                        // why: whether a `~` in a fallback is replaced differs between shells
                        _ => static_value(text, variable, None, home, Tilde::NotKnown, depth + 1)?,
                    }
                };
                if !stays_whole(&filled, in_double) {
                    return None;
                }
                out.push_str(&filled);
                rest = tail;
            }
            _ => {
                out.push(c);
                rest = after;
            }
        }
        at_start = false;
    }
    (!in_double).then_some(out)
}

/// True when `file_name` is how the provider's own program is named, on any platform.
fn is_own_program(provider: ProviderPlan, file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".ps1"]
        .iter()
        .find_map(|ending| lower.strip_suffix(ending))
        .unwrap_or(&lower);
    // why: the Gemini plan runs Antigravity, and an account may point it at the Gemini CLI instead
    stem == provider.binary_name() || (provider == ProviderPlan::Gemini && stem == "gemini")
}

/// The program a straight-line script ends in, as the script names it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EndProgram {
    /// Named by its whole path.
    Path(PathBuf),
    /// Named without a folder, so the shell looks for it in `PATH`. `path_changed` says the script changed `PATH` first, so where the shell finds it is not known.
    Name { name: String, path_changed: bool },
    /// Not known from the script: there is none, its name is put together when the script runs, or its path depends on where the script is started.
    NotKnown,
}

/// Where a straight-line script leaves things for the program it ends in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScriptEnd {
    /// What the variable holds for that program, when it holds anything.
    value: Option<String>,
    program: EndProgram,
}

/// The program a script's last command names.
fn end_program(
    word: &str,
    variable: &str,
    value: Option<&str>,
    home: Option<&Path>,
    path_changed: bool,
) -> EndProgram {
    let Some(text) = static_value(word, variable, value, home, Tilde::Replaced, 0) else {
        return EndProgram::NotKnown;
    };
    if text.is_empty() || text.contains('=') {
        return EndProgram::NotKnown;
    }
    if text.contains('/') {
        // why: a path that is not whole depends on the folder the script is started in
        return if Path::new(&text).is_absolute() {
            EndProgram::Path(PathBuf::from(text))
        } else {
            EndProgram::NotKnown
        };
    }
    EndProgram::Name {
        name: text,
        path_changed,
    }
}

/// Follows a shell script that is nothing but assignments, `export`, `set` and plain commands, without running any of it.
///
/// `inherited` is what the variable holds when the script starts. `None` when the script is more than that, or when what it does to the variable or to `HOME` cannot be told.
fn follow_script(
    script: &str,
    bash: bool,
    variable: &str,
    home: Option<&Path>,
    inherited: Option<&str>,
) -> Option<ScriptEnd> {
    let commands = lex_shell(script)?;
    // why: these forms change a variable from inside another word, where the walk below does not look
    for word in commands.iter().flatten() {
        let bare = word.trim_start_matches(['"', '\'']);
        for name in HOME_VARIABLES.iter().copied().chain([variable]) {
            if word.contains(&format!("${{{name}:="))
                || word.contains(&format!("${{{name}="))
                || bare
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with("+="))
            {
                return None;
            }
        }
    }
    // why: only bash replaces a `~` in an argument of `export` or `env`; `sh` may be a shell that leaves it as it is
    let argument_tilde = if bash {
        Tilde::Replaced
    } else {
        Tilde::NotKnown
    };
    let mut value = inherited.map(str::to_string);
    // why: a variable the script is started with is in its environment already, so a new value reaches the CLI without another `export`
    let mut exported = inherited.is_some();
    let mut exports_all = false;
    let mut path_changed = false;
    let mut launch: Option<String> = None;
    // The last program the script starts: where in the script, whether it replaces the shell, and its name as written.
    let mut ends_in: Option<(usize, bool, &str)> = None;
    let last = commands.len().saturating_sub(1);
    for (index, words) in commands.iter().enumerate() {
        let leading = words
            .iter()
            .take_while(|word| as_assignment(word).is_some())
            .count();
        let (assignments, rest) = words.split_at(leading);
        let prefix: Vec<(&str, &str)> = assignments
            .iter()
            .filter_map(|w| as_assignment(w))
            .collect();
        // why: a script that moves the home folder moves every CLI's usual login folder with it, which is not followed
        if prefix.iter().any(|(name, _)| HOME_VARIABLES.contains(name)) {
            return None;
        }
        let Some(command) = rest.first().map(String::as_str) else {
            for (name, raw) in prefix {
                if name == "PATH" {
                    path_changed = true;
                }
                if name == variable {
                    value = Some(static_value(
                        raw,
                        variable,
                        value.as_deref(),
                        home,
                        Tilde::Replaced,
                        0,
                    )?);
                    exported |= exports_all;
                }
            }
            continue;
        };
        if UNFOLLOWED_SHELL_WORDS.contains(&command) {
            return None;
        }
        match command {
            "export" => {
                // why: what a value in front of `export` is worth afterwards differs between shells
                if !prefix.is_empty() {
                    return None;
                }
                for arg in &rest[1..] {
                    match as_assignment(arg) {
                        Some((name, _)) if HOME_VARIABLES.contains(&name) => return None,
                        Some((name, raw)) if name == variable => {
                            value = Some(static_value(
                                raw,
                                variable,
                                value.as_deref(),
                                home,
                                argument_tilde,
                                0,
                            )?);
                            exported = true;
                        }
                        Some((name, _)) => path_changed |= name == "PATH",
                        None if arg == variable => exported = true,
                        None if is_plain_name(arg) => {}
                        // why: an option, a quoted word or a name put together when the script runs may export anything
                        None => return None,
                    }
                }
            }
            "set" => {
                if !prefix.is_empty() {
                    return None;
                }
                for arg in &rest[1..] {
                    if arg.starts_with('+') {
                        return None;
                    }
                    let short_a =
                        arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('a');
                    if (short_a && arg != "-o") || arg == "allexport" {
                        exports_all = true;
                    }
                }
            }
            _ => {
                let mut rest = rest;
                let mut given: Vec<(&str, &str, Tilde)> = prefix
                    .iter()
                    .map(|(name, raw)| (*name, *raw, Tilde::Replaced))
                    .collect();
                let replaces_shell = command == "exec";
                if replaces_shell {
                    rest = &rest[1..];
                    // why: `exec` with an option, or with only a redirection, is not a plain "run this program next"
                    if rest
                        .first()
                        .is_some_and(|word| word.starts_with('-') || word.contains(['<', '>']))
                    {
                        return None;
                    }
                }
                if rest
                    .first()
                    .is_some_and(|word| word == "env" || word.ends_with("/env"))
                {
                    rest = &rest[1..];
                    while let Some(word) = rest.first() {
                        if word.starts_with('-') {
                            return None;
                        }
                        let Some((name, raw)) = as_assignment(word) else {
                            break;
                        };
                        if HOME_VARIABLES.contains(&name) {
                            return None;
                        }
                        given.push((name, raw, argument_tilde));
                        rest = &rest[1..];
                    }
                }
                // why: `NAME=value` after the program's name is an argument whose meaning only that program knows
                if rest.iter().skip(1).any(|arg| {
                    as_assignment(arg.trim_start_matches(['"', '\'']))
                        .is_some_and(|(name, _)| name == variable || HOME_VARIABLES.contains(&name))
                }) {
                    return None;
                }
                let runs_something = !rest.is_empty();
                let is_end = (replaces_shell && runs_something) || index == last;
                for (name, raw, tilde) in given {
                    // why: where the shell looks for a program whose `PATH` is given on its own line differs between shells
                    path_changed |= name == "PATH" && is_end;
                    if name != variable {
                        continue;
                    }
                    // why: a value given to one command is gone for the next, so it only counts on the command the script ends in
                    if !is_end {
                        return None;
                    }
                    launch = Some(static_value(
                        raw,
                        variable,
                        value.as_deref(),
                        home,
                        tilde,
                        0,
                    )?);
                }
                if let Some(program) = rest.first() {
                    ends_in = Some((index, replaces_shell, program.as_str()));
                }
                if replaces_shell && runs_something {
                    break;
                }
            }
        }
    }
    let program = match ends_in {
        // why: only the command a script ends in runs with everything the script set up
        Some((index, replaces_shell, _)) if !(replaces_shell || index == last) => return None,
        Some((_, _, word)) => end_program(word, variable, value.as_deref(), home, path_changed),
        None => EndProgram::NotKnown,
    };
    let value = match (launch, value) {
        (Some(launch), _) => Some(launch),
        (None, Some(value)) if exported => Some(value),
        // why: a variable that is set but never exported does not reach the CLI, which is more likely a slip in the script than its purpose, so nothing is concluded from it
        (None, Some(_)) => return None,
        (None, None) => None,
    };
    Some(ScriptEnd { value, program })
}

/// What kind of program a file is, told from how it begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Launcher {
    /// Machine code, or a script in a language that is not a shell. What it does to its environment is not read.
    Program,
    /// A script for a POSIX shell that reads no start-up files, which can be followed line by line.
    Shell { bash: bool },
    /// A script whose first line loads other files or sets variables before the script runs.
    Loaded,
    /// Text for a command interpreter that is not followed line by line: another shell, a Windows command file, or a script with no first line saying what runs it.
    Text,
}

fn launcher_kind(head: &[u8]) -> Launcher {
    let Some(rest) = head.strip_prefix(b"#!") else {
        // why: a file that does not say what runs it is machine code when it holds a byte no text has, and text for whatever is handed it otherwise
        return if head.contains(&0) {
            Launcher::Program
        } else {
            Launcher::Text
        };
    };
    let line_end = rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
    let Ok(first_line) = std::str::from_utf8(&rest[..line_end]) else {
        return Launcher::Text;
    };
    let base = |word: &str| word.rsplit(['/', '\\']).next().unwrap_or(word).to_string();
    let mut words = first_line.split_whitespace();
    let Some(mut interpreter) = words.next().map(base) else {
        return Launcher::Text;
    };
    if interpreter == "env" {
        loop {
            match words.next() {
                Some("-S") => {}
                // why: `env` with any other option, or with a variable of its own, changes what the script starts with
                Some(word) if word.starts_with('-') || word.contains('=') => {
                    return Launcher::Loaded;
                }
                Some(word) => {
                    interpreter = base(word);
                    break;
                }
                None => return Launcher::Text,
            }
        }
    }
    let options: Vec<&str> = words.collect();
    match interpreter.as_str() {
        "sh" | "bash" | "dash" | "ash" | "ksh" => {
            // why: `-l` and `-i` read profile files first, and `-a`, `-c`, `-s` and the long options change what the lines below mean
            let plain = options.iter().all(|option| {
                option.strip_prefix('-').is_some_and(|flags| {
                    !flags.is_empty()
                        && flags
                            .chars()
                            .all(|flag| matches!(flag, 'e' | 'u' | 'f' | 'x' | 'v' | 'C'))
                })
            });
            if plain {
                Launcher::Shell {
                    bash: interpreter == "bash",
                }
            } else {
                Launcher::Loaded
            }
        }
        // why: these read files of their own before a script, or are not POSIX shells, so their scripts are not followed line by line
        "zsh" | "fish" | "csh" | "tcsh" | "mksh" | "ksh93" | "pdksh" | "yash" | "busybox"
        | "pwsh" | "powershell" | "nu" | "xonsh" | "elvish" | "rc" | "cmd" => {
            if options.is_empty() {
                Launcher::Text
            } else {
                Launcher::Loaded
            }
        }
        _ => Launcher::Program,
    }
}

fn contains_ignoring_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// True when `text` writes the variable `name`, or names it in any way other than reading it. `any_case` is for the command languages that do not tell upper case from lower case in a variable's name.
fn writes_variable(text: &str, name: &str, any_case: bool) -> bool {
    if any_case {
        return writes_variable(
            &text.to_ascii_lowercase(),
            &name.to_ascii_lowercase(),
            false,
        );
    }
    let mut from = 0;
    while let Some(found) = text[from..].find(name) {
        let at = from + found;
        let end = at + name.len();
        from = end;
        let (before, after) = (&text[..at], &text[end..]);
        if before.chars().next_back().is_some_and(is_name_char)
            || after.chars().next().is_some_and(is_name_char)
        {
            continue;
        }
        let assigned = after.trim_start_matches([' ', '\t']).starts_with('=');
        let lead = before.as_bytes();
        let powershell = lead.len() >= 5 && lead[lead.len() - 5..].eq_ignore_ascii_case(b"$env:");
        // The ways a script reads it: `$NAME`, `${NAME}` and `${NAME:-x}`, `%NAME%`, `$env:NAME`.
        let read = if before.ends_with("${") {
            !after.starts_with('=') && !after.starts_with(":=")
        } else if powershell {
            !assigned
        } else {
            before.ends_with('$') || before.ends_with('%')
        };
        if !read {
            return true;
        }
    }
    false
}

/// True when a script takes shell code, or the names of variables, from somewhere other than its own text, or hands its command to a program that does: `source`, `.`, `eval`, a declaration whose operand is put together when the script runs, as in `export "$name=$value"` and `export $(cat file)`, one of [`ENVIRONMENT_RUNNERS`] where a command stands, or one of [`USER_SWITCHERS`] anywhere.
// why: this is no shell parser. Where it cannot tell, it errs towards calling a launcher a wrapper, which stops a copy; the other way round would copy the wrong login
fn loads_at_run_time(text: &str) -> bool {
    const KEEPS_COMMAND_PLACE: &[&str] = &[
        "then", "do", "else", "elif", "if", "while", "until", "!", "{", "time", "command",
        "builtin", "exec",
    ];
    const DECLARATIONS: &[&str] = &["export", "declare", "typeset", "readonly", "local", "env"];
    // why: a line that ends in a backslash goes on in the next one
    let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
    for line in joined.lines() {
        // why: a comment is no command, and the first line of a script names what runs it
        if line.trim_start().starts_with('#') {
            continue;
        }
        if USER_SWITCHERS.iter().any(|word| holds_word(line, word)) {
            return true;
        }
        let mut at_command = true;
        // A declaration whose operands are still coming, and whether it is `env`.
        let mut declares: Option<bool> = None;
        // Where the reading stands inside that declaration: in a quoted string, in a command whose output is filled in, or right behind one.
        let mut quote: Option<char> = None;
        let mut parens = 0usize;
        let mut ticks = false;
        let mut glued = false;
        let mut token = String::new();
        let mut is_operand = false;
        for c in line.chars().chain(std::iter::once('\n')) {
            let separator = matches!(c, ';' | '&' | '|' | '(' | ')' | '`' | '\n');
            let inside = parens > 0 || ticks;
            if !(separator || c.is_whitespace()) {
                if token.is_empty() {
                    // why: a word that begins inside a string, inside a filled-in command or right behind one belongs to the operand before it
                    is_operand = declares.is_some() && quote.is_none() && !inside && !glued;
                }
                if declares.is_some() && !inside {
                    quote = match quote {
                        None if matches!(c, '"' | '\'') => Some(c),
                        Some(open) if open == c => None,
                        other => other,
                    };
                }
                token.push(c);
                continue;
            }
            let was_glued = std::mem::take(&mut glued);
            if token.is_empty() {
                // why: a backtick where an operand would begin is a command whose output names what is declared
                if c == '`' && declares.is_some() && quote.is_none() && !inside && !was_glued {
                    return true;
                }
            } else {
                let bare = token.trim_start_matches(['"', '\'']);
                if is_operand && let Some(is_env) = declares {
                    let (name, has_value) = bare
                        .split_once('=')
                        .map_or((bare, false), |(name, _)| (name, true));
                    // why: a name that is filled in when the script runs may be the login folder's variable
                    if name.contains('$') || (c == '`' && !has_value) {
                        return true;
                    }
                    if is_env && !bare.starts_with('-') && as_assignment(bare).is_none() {
                        // The program `env` starts stands where a command does.
                        declares = None;
                        quote = None;
                        at_command = true;
                    }
                }
                let word = token.trim_matches(['"', '\'', '\\']);
                if word == "source" || word == "eval" || (at_command && word == ".") {
                    return true;
                }
                let name = word.rsplit('/').next().unwrap_or(word);
                if at_command && is_environment_runner(name) {
                    return true;
                }
                // why: what a command inside `$(...)` declares is gone when that command ends
                if at_command && !inside && DECLARATIONS.contains(&name) {
                    declares = Some(name == "env");
                    quote = None;
                }
                at_command = at_command
                    && (KEEPS_COMMAND_PLACE.contains(&word) || as_assignment(word).is_some());
                token.clear();
            }
            match c {
                '(' => {
                    if declares.is_some() {
                        parens += 1;
                    }
                    at_command = true;
                }
                ')' if parens > 0 => {
                    parens -= 1;
                    // Back in the declaration when this was its last open command, right behind what that command filled in.
                    glued = parens == 0 && !ticks;
                    at_command = !glued;
                }
                '`' if declares.is_some() => {
                    ticks = !ticks;
                    glued = !ticks && parens == 0;
                    at_command = !glued;
                }
                ';' | '&' | '|' | ')' | '`' | '\n' => {
                    at_command = true;
                    if !inside {
                        declares = None;
                        quote = None;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

/// True when the text of a launcher shows it to be more than the provider's program under its own name: it names the login-folder variable, writes a variable the home folder hangs on, loads shell code or variables that are not in the file, or hands the CLI to a program that runs it as someone else.
fn shows_wrapper_evidence(text: &str, variable: &str, any_case: bool) -> bool {
    contains_ignoring_ascii_case(text.as_bytes(), variable.as_bytes())
        || HOME_VARIABLES
            .iter()
            .any(|name| writes_variable(text, name, any_case))
        || loads_at_run_time(text)
}

/// The beginning of a program file, and whether that is all of it. `None` for anything that is not a file that can be read.
fn read_head(path: &Path) -> Option<(Vec<u8>, bool)> {
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let limit = u64::try_from(MAX_WRAPPER_SCRIPT_BYTES).unwrap_or(u64::MAX);
    let mut head = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut head)
        .ok()?;
    let whole = head.len() <= MAX_WRAPPER_SCRIPT_BYTES;
    head.truncate(MAX_WRAPPER_SCRIPT_BYTES);
    Some((head, whole))
}

/// Where a shell finds a program it is given by name alone.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lookup {
    Found(PathBuf),
    /// No folder of the search path holds it.
    Missing,
    /// It depends on the folder the script is started in, or on rules this platform has for program names.
    NotKnown,
}

#[cfg(unix)]
fn find_on_search_path(search_path: &[PathBuf], name: &str) -> Lookup {
    use std::os::unix::fs::PermissionsExt as _;
    for dir in search_path {
        // why: an entry that is not a whole path means the folder the script happens to be started in
        if !dir.is_absolute() {
            return Lookup::NotKnown;
        }
        let candidate = dir.join(name);
        let runs = std::fs::metadata(&candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
        if runs {
            return Lookup::Found(candidate);
        }
    }
    Lookup::Missing
}

#[cfg(not(unix))]
fn find_on_search_path(_search_path: &[PathBuf], _name: &str) -> Lookup {
    // why: which file a name stands for here also hangs on `PATHEXT`, which is not followed
    Lookup::NotKnown
}

/// Where the program a turn starts really is on this machine. `None` when it is not installed here.
// why: a turn finds a bare name in the folders it searches and never in the folder the daemon happens to run in, so a file of that name there is not the program
fn real_program(program: &Path) -> Option<PathBuf> {
    if program.components().count() < 2 {
        return None;
    }
    std::fs::canonicalize(program).ok()
}

/// Follows the program a turn starts to the provider's CLI, one program at a time, without running any of them.
#[derive(Debug, Clone, Copy)]
struct WrapperChain<'a> {
    provider: ProviderPlan,
    variable: &'a str,
    home: Option<&'a Path>,
    search_path: &'a [PathBuf],
}

impl WrapperChain<'_> {
    fn settled(value: Option<String>) -> WrapperHome {
        match value {
            None => WrapperHome::Unset,
            Some(value) if Path::new(&value).is_absolute() => WrapperHome::Sets(value),
            // why: a folder that is not a whole path depends on where the CLI is started
            Some(_) => WrapperHome::Decides,
        }
    }

    /// What the CLI is started with when `program` runs with the variable holding `inherited`.
    ///
    /// `believed` is true once the chain has passed a program under the provider's own name.
    fn follow(
        &self,
        program: &Path,
        inherited: Option<String>,
        believed: bool,
        seen: &mut Vec<PathBuf>,
    ) -> WrapperHome {
        let own = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| is_own_program(self.provider, name))
        };
        let runner = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_environment_runner)
        };
        let real = real_program(program);
        if runner(program) || real.as_deref().is_some_and(runner) {
            return WrapperHome::Decides;
        }
        // why: a program under the provider's own name is that provider's CLI, and so is what a link under any name leads to when that is named so
        let believed = believed || own(program) || real.as_deref().is_some_and(own);
        let by_name = |value: Option<String>| {
            if believed {
                Self::settled(value)
            } else {
                WrapperHome::Decides
            }
        };
        // A program that is not installed here cannot be read; only its name speaks for it.
        let Some(real) = real else {
            return by_name(inherited);
        };
        if seen.len() >= MAX_WRAPPER_HOPS || seen.contains(&real) {
            return WrapperHome::Decides;
        }
        let Some((head, whole)) = read_head(&real) else {
            return by_name(inherited);
        };
        // why: command files and PowerShell scripts do not tell `userprofile` from `USERPROFILE`
        let any_case = real
            .extension()
            .and_then(|ending| ending.to_str())
            .is_some_and(|ending| {
                ["cmd", "bat", "ps1"]
                    .iter()
                    .any(|known| ending.eq_ignore_ascii_case(known))
            });
        seen.push(real);
        match launcher_kind(&head) {
            Launcher::Program => by_name(inherited),
            Launcher::Loaded => WrapperHome::Decides,
            // why: a script that is not read to its end may do anything after the part that was read
            Launcher::Shell { .. } | Launcher::Text if !whole => WrapperHome::Decides,
            kind => {
                let text = String::from_utf8_lossy(&head);
                if let Launcher::Shell { bash } = kind
                    && let Some(end) =
                        follow_script(&text, bash, self.variable, self.home, inherited.as_deref())
                {
                    return self.follow_end(end, believed, seen);
                }
                // why: a launcher under the provider's own name that cannot be followed line by line is still that provider's CLI, unless its text shows that it picks a folder or loads what does
                if believed && !shows_wrapper_evidence(&text, self.variable, any_case) {
                    Self::settled(inherited)
                } else {
                    WrapperHome::Decides
                }
            }
        }
    }

    fn follow_end(&self, end: ScriptEnd, believed: bool, seen: &mut Vec<PathBuf>) -> WrapperHome {
        let by_name = |named_own: bool, value: Option<String>| {
            if believed || named_own {
                Self::settled(value)
            } else {
                WrapperHome::Decides
            }
        };
        match end.program {
            EndProgram::Path(path) => self.follow(&path, end.value, believed, seen),
            EndProgram::Name { name, .. } if is_environment_runner(&name) => WrapperHome::Decides,
            EndProgram::Name {
                name,
                path_changed: false,
            } => match find_on_search_path(self.search_path, &name) {
                Lookup::Found(path) => self.follow(&path, end.value, believed, seen),
                Lookup::Missing => by_name(is_own_program(self.provider, &name), end.value),
                Lookup::NotKnown => by_name(false, end.value),
            },
            EndProgram::Name { .. } | EndProgram::NotKnown => by_name(false, end.value),
        }
    }
}

/// What the program a turn starts leaves in the variable its CLI reads the login folder from, when the turn hands it `given`. Nothing is run.
///
/// A shell script that is nothing but assignments and plain commands is followed line by line, from program to program, until the provider's CLI is reached. A program under the provider's own name that cannot be followed that way is taken to be that CLI, unless it is a script whose text shows otherwise. Everything else decides for itself, and so does anything that hands the CLI to one of [`ENVIRONMENT_RUNNERS`]; its folder is never guessed.
// why: guessing the usual folder for a program that picks another one would copy a different account's login into the VM
fn wrapper_home(
    provider: ProviderPlan,
    program: &Path,
    variable: &str,
    home: Option<&Path>,
    search_path: &[PathBuf],
    given: Option<String>,
) -> WrapperHome {
    let chain = WrapperChain {
        provider,
        variable,
        home,
        search_path,
    };
    chain.follow(program, given, false, &mut Vec::new())
}

/// The folder an account's CLI keeps its login in on this machine: the one a host turn of the same account would use.
pub fn resolve_login_dir(
    seat: &LoginSeat,
    host_home: Option<&Path>,
) -> Result<PathBuf, LoginIssue> {
    let provider = seat.provider;
    let (Some(dir_name), Some(variable)) = (login_dir_name(provider), home_variable(provider))
    else {
        return Err(LoginIssue::NoLoginFile);
    };
    // why: a folder that is not a whole path depends on where the CLI is started, so it says nothing about where the login is
    if seat
        .explicit_dir
        .as_ref()
        .is_some_and(|dir| !dir.is_absolute())
    {
        return Err(LoginIssue::FolderNotAbsolute);
    }
    let told = match (seat.program.as_ref(), seat.explicit_dir.as_ref()) {
        (None, _) => None,
        (Some(program), None) => Some(wrapper_home(
            provider,
            program,
            variable,
            host_home,
            &seat.search_path,
            None,
        )),
        // why: a folder whose name is not text cannot be followed through a script, so it is taken as the account gives it
        (Some(program), Some(dir)) => dir.to_str().map(|given| {
            wrapper_home(
                provider,
                program,
                variable,
                host_home,
                &seat.search_path,
                Some(given.to_string()),
            )
        }),
    };
    match (told, seat.explicit_dir.as_ref()) {
        // The program was followed to the CLI: this is the folder it is started with.
        (Some(WrapperHome::Sets(value)), _) => {
            Ok(dir_for_variable_value(provider, Path::new(&value)))
        }
        // why: the folder the account names is what the daemon hands to its program, so it stands whenever that program cannot be shown to pick another one
        (_, Some(dir)) => Ok(dir_for_variable_value(provider, dir)),
        (Some(WrapperHome::Decides), None) => Err(LoginIssue::WrapperDecides {
            wrapper: seat
                .program
                .as_ref()
                .and_then(|program| program.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }),
        (Some(WrapperHome::Unset) | None, None) => host_home
            .filter(|home| home.is_absolute())
            .map(|home| home.join(dir_name))
            .ok_or(LoginIssue::NoHostHome),
    }
}

fn unreadable(file: &'static str, err: &std::io::Error) -> LoginIssue {
    LoginIssue::Unreadable {
        file,
        kind: err.kind(),
    }
}

/// What tells one file from every other on this machine, where the platform says.
#[cfg(unix)]
fn file_identity(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    Some((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_identity(_meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

/// Opens a file that was checked a moment ago, without following a link that took its place since and without waiting on something that is not a file.
#[cfg(unix)]
fn open_checked(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC)
        .open(path)
}

#[cfg(not(unix))]
fn open_checked(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// One login file after every check that needs no reading: where it really is, and which file that was.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LocatedFile {
    real_path: PathBuf,
    identity: Option<(u64, u64)>,
}

/// Where one login file really is. `None` when the account has no such file.
fn locate_login_file(dir: &Path, spec: &LoginFileSpec) -> Result<Option<LocatedFile>, LoginIssue> {
    let file = spec.host_name;
    let path = dir.join(file);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // why: a login folder that is itself a file, or missing, holds no login
        Err(err) if err.kind() == std::io::ErrorKind::NotADirectory => return Ok(None),
        Err(err) => return Err(unreadable(file, &err)),
    }
    let real_dir = std::fs::canonicalize(dir).map_err(|err| unreadable(file, &err))?;
    let real_path = match std::fs::canonicalize(&path) {
        Ok(real) => real,
        // why: a link to nothing is no login
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(unreadable(file, &err)),
    };
    // why: a link may point anywhere on the machine, and only what lies in the login folder is this account's login
    if !real_path.starts_with(&real_dir) {
        return Err(LoginIssue::LeavesFolder { file });
    }
    let meta = std::fs::metadata(&real_path).map_err(|err| unreadable(file, &err))?;
    if !meta.is_file() {
        return Err(LoginIssue::NotAFile { file });
    }
    if meta.len() > MAX_LOGIN_FILE_BYTES {
        return Err(LoginIssue::TooLarge { file });
    }
    if meta.len() == 0 {
        return Ok(None);
    }
    Ok(Some(LocatedFile {
        identity: file_identity(&meta),
        real_path,
    }))
}

/// Reads a located login file, with the same limits checked again on the open file.
fn read_login_file(
    located: &LocatedFile,
    file: &'static str,
) -> Result<Zeroizing<Vec<u8>>, LoginIssue> {
    let handle = open_checked(&located.real_path).map_err(|err| match err.kind() {
        // why: the path was a file a moment ago; a link in its place now means it was swapped, and whatever it points at was never checked
        std::io::ErrorKind::NotFound => LoginIssue::Changed { file },
        _ if is_link_refusal(&err) => LoginIssue::Changed { file },
        _ => unreadable(file, &err),
    })?;
    let meta = handle.metadata().map_err(|err| unreadable(file, &err))?;
    // why: the checks were made on a path, and a path can be made to name another file between the check and the read; what is read must be the file that was checked
    if file_identity(&meta) != located.identity {
        return Err(LoginIssue::Changed { file });
    }
    if !meta.is_file() {
        return Err(LoginIssue::NotAFile { file });
    }
    if meta.len() > MAX_LOGIN_FILE_BYTES {
        return Err(LoginIssue::TooLarge { file });
    }
    let expected = usize::try_from(meta.len()).map_err(|_| LoginIssue::TooLarge { file })?;
    // why: room for the whole file is taken at once, so growing the buffer never leaves a copy of the login behind in freed memory
    let mut bytes = Zeroizing::new(Vec::with_capacity(expected.saturating_add(1)));
    handle
        .take(meta.len().saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| unreadable(file, &err))?;
    if bytes.len() != expected {
        return Err(LoginIssue::Changed { file });
    }
    Ok(bytes)
}

/// True when opening failed because the last part of the path is a link.
#[cfg(unix)]
fn is_link_refusal(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(nix::libc::ELOOP)
}

#[cfg(not(unix))]
fn is_link_refusal(_err: &std::io::Error) -> bool {
    false
}

/// Every file of a seat's login with where it really is, in the order of [`login_files`].
fn locate_login(
    seat: &LoginSeat,
    host_home: Option<&Path>,
) -> Result<Vec<(&'static LoginFileSpec, Option<LocatedFile>)>, LoginIssue> {
    let specs = login_files(seat.provider);
    if specs.is_empty() {
        return Err(LoginIssue::NoLoginFile);
    }
    let dir = match resolve_login_dir(seat, host_home) {
        Ok(dir) => dir,
        // why: Helmroom's Gemini plan runs Antigravity, whose login is a daemon's state whatever folder its launcher picks. A launcher that cannot be followed therefore changes nothing: there is no login file to copy, a Gemini CLI login is not copied on a guess, and a turn is not stopped over it
        Err(LoginIssue::WrapperDecides { .. }) if seat.provider == ProviderPlan::Gemini => {
            return Err(LoginIssue::LocalDaemonOnly);
        }
        Err(issue) => return Err(issue),
    };
    let mut found = Vec::with_capacity(specs.len());
    for spec in specs {
        let located = locate_login_file(&dir, spec)?;
        if located.is_none() && spec.required {
            // why: Helmroom's Gemini plan runs Antigravity, whose login is a daemon's state; only a Gemini CLI login is a file
            return Err(if seat.provider == ProviderPlan::Gemini {
                LoginIssue::LocalDaemonOnly
            } else {
                LoginIssue::NotFound {
                    file: spec.host_name,
                }
            });
        }
        found.push((spec, located));
    }
    Ok(found)
}

fn digest_of(files: &[LoginFile], absent: &[&'static str]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for file in files {
        hasher.update(b"file\0");
        hasher.update(file.guest_rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(
            u64::try_from(file.bytes.len())
                .unwrap_or(u64::MAX)
                .to_be_bytes(),
        );
        hasher.update(&file.bytes[..]);
    }
    for rel in absent {
        hasher.update(b"absent\0");
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
    }
    hasher.finalize().into()
}

/// Reads the login of one account from this machine. Touches the file system, so call it from a blocking thread.
pub fn read_login(seat: &LoginSeat, host_home: Option<&Path>) -> Result<LoginBundle, LoginIssue> {
    let located = locate_login(seat, host_home)?;
    let mut files = Vec::new();
    let mut absent = Vec::new();
    for (spec, found) in located {
        match found {
            Some(found) => files.push(LoginFile {
                guest_rel: spec.guest_rel,
                bytes: read_login_file(&found, spec.host_name)?,
            }),
            None => absent.push(spec.guest_rel),
        }
    }
    let digest = digest_of(&files, &absent);
    Ok(LoginBundle {
        provider: seat.provider,
        files,
        absent,
        digest,
    })
}

/// Says that a login file is not where `keeper` has it, such as "this Codex account keeps its login".
fn not_found_reason(provider: ProviderPlan, file: &str, keeper: &str) -> String {
    let mut text = format!("No `{file}` was found where {keeper} on this machine.");
    // why: on macOS the Claude CLI keeps its login in the Keychain, and saying only "not found" would send someone looking for a file that never exists
    if provider == ProviderPlan::Claude && cfg!(target_os = "macos") {
        text.push_str(
            " On macOS, Claude Code keeps its login in the Keychain, which cannot be copied.",
        );
    }
    text
}

/// The status of a login that was found and passed every check.
fn syncable_status() -> SandboxCliLoginStatus {
    SandboxCliLoginStatus {
        available: true,
        syncable: true,
        state: SandboxCliLoginState::Syncable,
        reason: String::new(),
        fix: String::new(),
        accounts: Vec::new(),
    }
}

/// Whether the login of one account could be copied, found without reading any of it.
#[must_use]
pub fn login_status(seat: &LoginSeat, host_home: Option<&Path>) -> SandboxCliLoginStatus {
    match locate_login(seat, host_home) {
        Ok(_) => syncable_status(),
        Err(issue) => issue.status(seat.provider),
    }
}

/// One connected account, as login sync sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectSeat {
    pub account_id: String,
    pub seat: LoginSeat,
    /// True when the account already carries a token into a VM as a variable, so no file is copied for it.
    pub token_forwarded: bool,
}

const fn state_rank(state: SandboxCliLoginState) -> u8 {
    match state {
        SandboxCliLoginState::Syncable => 5,
        SandboxCliLoginState::Blocked => 4,
        SandboxCliLoginState::Unresolved => 3,
        SandboxCliLoginState::LocalDaemonOnly => 2,
        SandboxCliLoginState::NotFound => 1,
        SandboxCliLoginState::TokenForwarded => 0,
    }
}

/// What each provider's local CLI login is good for, across the connected accounts that would need it.
///
/// A provider is `syncable` when the login of at least one of its accounts can be copied; `accounts` says where each one stands. A provider with no connected account is judged by `default_seat`, which is what a turn without an account runs as.
/// Touches the file system, so call it from a blocking thread.
#[must_use]
pub fn detect_cli_logins(
    seats: &[DetectSeat],
    default_seat: &dyn Fn(ProviderPlan) -> LoginSeat,
    host_home: Option<&Path>,
) -> BTreeMap<ProviderPlan, SandboxCliLoginStatus> {
    let mut out = BTreeMap::new();
    for provider in SANDBOX_CLI_LOGIN_PROVIDERS {
        let mine: Vec<&DetectSeat> = seats
            .iter()
            .filter(|seat| seat.seat.provider == provider)
            .collect();
        if mine.is_empty() {
            let status = match locate_login(&default_seat(provider), host_home) {
                Ok(_) => syncable_status(),
                // why: with no account connected there is no "this account" for the reason to speak of
                Err(issue) => SandboxCliLoginStatus {
                    reason: issue.reason_without_account(provider),
                    fix: issue.fix_without_account(provider),
                    ..issue.status(provider)
                },
            };
            out.insert(provider, status);
            continue;
        }
        let mut accounts = Vec::with_capacity(mine.len());
        let mut best: Option<SandboxCliLoginStatus> = None;
        for seat in mine {
            if seat.token_forwarded {
                accounts.push(SandboxCliLoginAccount {
                    account_id: seat.account_id.clone(),
                    state: SandboxCliLoginState::TokenForwarded,
                    reason: String::new(),
                    fix: String::new(),
                });
                continue;
            }
            let status = login_status(&seat.seat, host_home);
            accounts.push(SandboxCliLoginAccount {
                account_id: seat.account_id.clone(),
                state: status.state,
                reason: status.reason.clone(),
                fix: status.fix.clone(),
            });
            if best
                .as_ref()
                .is_none_or(|known| state_rank(status.state) > state_rank(known.state))
            {
                best = Some(status);
            }
        }
        let mut status = best.unwrap_or_else(|| SandboxCliLoginStatus {
            available: false,
            syncable: false,
            state: SandboxCliLoginState::TokenForwarded,
            reason: format!(
                "The connected {} accounts already work in VMs with their token, so no login file is copied.",
                provider.display_name()
            ),
            fix: String::new(),
            accounts: Vec::new(),
        });
        status.accounts = accounts;
        out.insert(provider, status);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEX_LOGIN: &str = "{\"note\":\"synthetic codex login for tests\"}";
    const CLAUDE_LOGIN: &str = "{\"note\":\"synthetic claude login for tests\"}";
    const GROK_LOGIN: &str = "{\"note\":\"synthetic grok login for tests\"}";
    const GEMINI_LOGIN: &str = "{\"note\":\"synthetic gemini login for tests\"}";
    const GEMINI_ACCOUNTS: &str = "{\"active\":\"tester at example\"}";
    /// A stand-in for a compiled program: nothing in it is ever read as a script.
    const COMPILED: &str =
        "\u{7f}ELF\u{2}\u{1}\u{1}\u{0}\u{0}\u{0} CODEX_HOME CLAUDE_CONFIG_DIR machine code";

    /// An account that names its login folder and no program of its own.
    fn seat(provider: ProviderPlan, dir: &Path) -> LoginSeat {
        LoginSeat {
            explicit_dir: Some(dir.to_path_buf()),
            ..plain_seat(provider)
        }
    }

    /// An account that names neither a folder nor a program.
    fn plain_seat(provider: ProviderPlan) -> LoginSeat {
        LoginSeat {
            provider,
            explicit_dir: None,
            program: None,
            search_path: Vec::new(),
        }
    }

    /// An account that names no folder and runs `program`, which finds no other program by name alone.
    fn program_seat(provider: ProviderPlan, program: PathBuf) -> LoginSeat {
        LoginSeat {
            program: Some(program),
            ..plain_seat(provider)
        }
    }

    fn write(dir: &Path, name: &str, content: &str) {
        std::fs::create_dir_all(dir).expect("fixture folder");
        std::fs::write(dir.join(name), content).expect("fixture file");
    }

    /// Writes a program file that may be run, and says where it is.
    fn wrapper(dir: &Path, name: &str, script: &str) -> PathBuf {
        write(dir, name, script);
        let path = dir.join(name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("fixture mode");
        }
        path
    }

    #[test]
    fn each_provider_copies_only_its_named_login_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for (provider, name, content, guest) in [
            (
                ProviderPlan::Codex,
                "auth.json",
                CODEX_LOGIN,
                ".codex/auth.json",
            ),
            (
                ProviderPlan::Claude,
                ".credentials.json",
                CLAUDE_LOGIN,
                ".claude/.credentials.json",
            ),
            (
                ProviderPlan::Grok,
                "auth.json",
                GROK_LOGIN,
                ".grok/auth.json",
            ),
        ] {
            let dir = tmp.path().join(provider.id());
            write(&dir, name, content);
            // Everything else a login folder holds stays where it is.
            for other in [
                "logs_2.sqlite",
                "history.jsonl",
                "config.toml",
                ".env",
                ".git-credentials",
                "id_ed25519",
            ] {
                write(&dir, other, "must never be read");
            }
            write(&dir.join("sessions"), "one.jsonl", "must never be read");
            write(&dir.join("projects"), "auth.json", "must never be read");

            let bundle = read_login(&seat(provider, &dir), None).expect("login");
            assert_eq!(bundle.files.len(), 1, "{provider:?}");
            assert_eq!(bundle.files[0].guest_rel, guest);
            assert_eq!(&bundle.files[0].bytes[..], content.as_bytes());
            assert!(bundle.absent.is_empty());
            let status = login_status(&seat(provider, &dir), None);
            assert!(status.available && status.syncable && status.reason.is_empty());
            assert_eq!(status.state, SandboxCliLoginState::Syncable);
        }
        for provider in [
            ProviderPlan::OpenCode,
            ProviderPlan::OpenCodeGo,
            ProviderPlan::OpenRouter,
        ] {
            assert!(login_files(provider).is_empty());
            assert_eq!(
                read_login(&seat(provider, tmp.path()), None).err(),
                Some(LoginIssue::NoLoginFile)
            );
        }
    }

    #[test]
    fn the_names_that_are_copied_are_a_fixed_list() {
        let all: Vec<(&str, &str)> = ProviderPlan::ALL
            .into_iter()
            .flat_map(login_files)
            .map(|spec| (spec.host_name, spec.guest_rel))
            .collect();
        assert_eq!(
            all,
            vec![
                (".credentials.json", ".claude/.credentials.json"),
                ("auth.json", ".codex/auth.json"),
                ("oauth_creds.json", ".gemini/oauth_creds.json"),
                ("google_accounts.json", ".gemini/google_accounts.json"),
                ("auth.json", ".grok/auth.json"),
            ]
        );
        for (host, guest) in all {
            assert!(!host.contains('/') && !host.contains(".."), "{host}");
            assert!(!guest.starts_with('/') && !guest.contains(".."), "{guest}");
        }
    }

    #[test]
    fn login_paths_are_known_wherever_a_home_folder_lies() {
        for rel in [
            ".codex/auth.json",
            "home/user/.codex/auth.json",
            ".claude/.credentials.json",
            "nested/.grok/auth.json",
            ".gemini/oauth_creds.json",
            ".gemini/google_accounts.json",
            ".codex/.helmroom-login-sync",
            ".claude/.helmroom-login-incoming/.credentials.json",
            ".helmroom-login-incoming",
            "any/.helmroom-login-sync",
        ] {
            assert!(is_login_path(rel), "{rel}");
        }
        for rel in [
            "auth.json",
            "src/auth.json",
            ".codex/config.toml",
            "x.codex/auth.json",
            ".codex/auth.json.bak",
            ".codex/sessions/auth.json",
            "notes/.credentials.json",
            ".helmroom-login-sync.txt",
            "docs/helmroom-login-sync",
        ] {
            assert!(!is_login_path(rel), "{rel}");
        }
    }

    #[test]
    fn a_gemini_cli_login_is_copied_and_an_antigravity_one_is_not() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let dir = home.join(".gemini");
        let gemini = plain_seat(ProviderPlan::Gemini);
        write(&dir, "oauth_creds.json", GEMINI_LOGIN);
        let alone = read_login(&gemini, Some(&home)).expect("login");
        assert_eq!(alone.files.len(), 1);
        assert_eq!(alone.files[0].guest_rel, ".gemini/oauth_creds.json");
        assert_eq!(alone.absent, vec![".gemini/google_accounts.json"]);

        write(&dir, "google_accounts.json", GEMINI_ACCOUNTS);
        let both = read_login(&gemini, Some(&home)).expect("login");
        assert_eq!(both.files.len(), 2);
        assert_eq!(both.files[1].guest_rel, ".gemini/google_accounts.json");
        assert_eq!(&both.files[1].bytes[..], GEMINI_ACCOUNTS.as_bytes());
        assert!(both.absent.is_empty());
        assert_ne!(alone.digest, both.digest, "an optional file counts");

        // A folder handed to the Gemini CLI stands for the home folder, so the login is one level below it and never in the folder itself.
        let other = tmp.path().join("gemini-home");
        write(&other.join(".gemini"), "oauth_creds.json", GEMINI_LOGIN);
        let nested = read_login(&seat(ProviderPlan::Gemini, &other), Some(&home)).expect("login");
        assert_eq!(nested.digest, alone.digest);
        let flat = tmp.path().join("gemini-flat");
        write(&flat, "oauth_creds.json", GEMINI_LOGIN);
        assert_eq!(
            read_login(&seat(ProviderPlan::Gemini, &flat), Some(&home)).err(),
            Some(LoginIssue::LocalDaemonOnly)
        );

        // Antigravity keeps daemon state, never a login file; none of it is read.
        let agy_home = tmp.path().join("agy-home");
        let agy_dir = agy_home.join(".gemini");
        write(
            &agy_dir.join("antigravity-cli"),
            "state.sqlite",
            "daemon state",
        );
        write(&agy_dir, "google_accounts.json", GEMINI_ACCOUNTS);
        let issue = read_login(&gemini, Some(&agy_home)).expect_err("no login");
        assert_eq!(issue, LoginIssue::LocalDaemonOnly);
        assert!(!issue.stops_turn());
        let status = login_status(&gemini, Some(&agy_home));
        assert!(!status.available && !status.syncable);
        assert_eq!(status.state, SandboxCliLoginState::LocalDaemonOnly);
        assert_eq!(
            status.reason,
            "Antigravity (agy) uses a local daemon and cannot be synced as a standalone auth file."
        );

        // A launcher that may pick a folder of its own changes nothing about Antigravity: there is still no login file, and that never stops a turn. The Gemini CLI login in the usual folder is not copied on a guess.
        let launcher = wrapper(&tmp.path().join("bin"), "agy-pick", "exec agy \"$@\"\n");
        let through = program_seat(ProviderPlan::Gemini, launcher);
        assert_eq!(
            resolve_login_dir(&through, Some(&home)).err(),
            Some(LoginIssue::WrapperDecides {
                wrapper: "agy-pick".to_string()
            })
        );
        let issue = read_login(&through, Some(&home)).expect_err("nothing is copied on a guess");
        assert_eq!(issue, LoginIssue::LocalDaemonOnly);
        assert!(!issue.stops_turn());
        assert_eq!(
            login_status(&through, Some(&home)).state,
            SandboxCliLoginState::LocalDaemonOnly
        );
    }

    #[test]
    fn the_digest_follows_the_content_and_nothing_else() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex");
        write(&dir, "auth.json", CODEX_LOGIN);
        let first = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");
        let again = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");
        assert_eq!(first.digest, again.digest);
        write(&dir, "config.toml", "model = \"other\"");
        let unrelated = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");
        assert_eq!(first.digest, unrelated.digest, "other files do not count");
        write(
            &dir,
            "auth.json",
            "{\"note\":\"synthetic codex login, renewed\"}",
        );
        let renewed = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");
        assert_ne!(first.digest, renewed.digest);

        // The same bytes for another provider are another login.
        let grok = tmp.path().join("grok");
        write(&grok, "auth.json", CODEX_LOGIN);
        let other = read_login(&seat(ProviderPlan::Grok, &grok), None).expect("login");
        assert_ne!(first.digest, other.digest);
    }

    #[test]
    fn a_file_over_the_limit_is_refused_and_one_at_the_limit_is_read() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex");
        let limit = usize::try_from(MAX_LOGIN_FILE_BYTES).expect("limit fits");
        write(&dir, "auth.json", &"a".repeat(limit));
        let full = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");
        assert_eq!(full.files[0].bytes.len(), limit);

        write(&dir, "auth.json", &"a".repeat(limit + 1));
        let issue = read_login(&seat(ProviderPlan::Codex, &dir), None).expect_err("too large");
        assert_eq!(issue, LoginIssue::TooLarge { file: "auth.json" });
        assert!(issue.stops_turn());
        let status = login_status(&seat(ProviderPlan::Codex, &dir), None);
        assert!(status.available && !status.syncable);
        assert_eq!(status.state, SandboxCliLoginState::Blocked);
        assert!(status.reason.contains("256 KiB"), "{}", status.reason);
        assert!(!status.reason.contains("aaaa"));
    }

    #[test]
    fn a_missing_or_empty_login_is_reported_and_does_not_stop_a_turn() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex");
        std::fs::create_dir_all(&dir).expect("folder");
        for case in ["no file", "empty file", "no folder"] {
            let target = match case {
                "empty file" => {
                    write(&dir, "auth.json", "");
                    dir.clone()
                }
                "no folder" => tmp.path().join("absent"),
                _ => dir.clone(),
            };
            let issue =
                read_login(&seat(ProviderPlan::Codex, &target), None).expect_err("no login");
            assert_eq!(issue, LoginIssue::NotFound { file: "auth.json" }, "{case}");
            assert!(!issue.stops_turn());
            let status = login_status(&seat(ProviderPlan::Codex, &target), None);
            assert!(!status.available && !status.syncable, "{case}");
            assert_eq!(status.state, SandboxCliLoginState::NotFound);
        }
    }

    #[test]
    fn something_that_is_not_a_regular_file_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("grok");
        std::fs::create_dir_all(dir.join("auth.json")).expect("a folder named like the login");
        let issue = read_login(&seat(ProviderPlan::Grok, &dir), None).expect_err("not a file");
        assert_eq!(issue, LoginIssue::NotAFile { file: "auth.json" });
        assert!(issue.stops_turn());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_login_folder_is_refused_and_one_inside_is_followed() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("elsewhere");
        write(&outside, "id_ed25519", "a file that is not a login");
        let dir = tmp.path().join("claude");
        std::fs::create_dir_all(&dir).expect("folder");
        symlink(outside.join("id_ed25519"), dir.join(".credentials.json")).expect("link");
        let issue = read_login(&seat(ProviderPlan::Claude, &dir), None).expect_err("escapes");
        assert_eq!(
            issue,
            LoginIssue::LeavesFolder {
                file: ".credentials.json"
            }
        );
        assert!(issue.stops_turn());
        let status = login_status(&seat(ProviderPlan::Claude, &dir), None);
        assert_eq!(status.state, SandboxCliLoginState::Blocked);
        assert!(status.available && !status.syncable);

        // A link that stays in the folder is the account's own file under another name.
        let inside = tmp.path().join("codex");
        write(&inside, "auth.real.json", CODEX_LOGIN);
        symlink("auth.real.json", inside.join("auth.json")).expect("link");
        let bundle = read_login(&seat(ProviderPlan::Codex, &inside), None).expect("login");
        assert_eq!(&bundle.files[0].bytes[..], CODEX_LOGIN.as_bytes());

        // The folder itself may be a link: what counts is where the file ends up relative to it.
        let linked = tmp.path().join("codex-link");
        symlink(&inside, &linked).expect("folder link");
        let through = read_login(&seat(ProviderPlan::Codex, &linked), None).expect("login");
        assert_eq!(through.digest, bundle.digest);

        // A link to nothing is no login.
        let dangling = tmp.path().join("grok");
        std::fs::create_dir_all(&dangling).expect("folder");
        symlink(tmp.path().join("gone"), dangling.join("auth.json")).expect("link");
        assert_eq!(
            read_login(&seat(ProviderPlan::Grok, &dangling), None).err(),
            Some(LoginIssue::NotFound { file: "auth.json" })
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_swapped_after_it_was_checked_is_not_read() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("elsewhere");
        write(
            &outside,
            "auth.json",
            "a file that is not this account's login",
        );
        let dir = tmp.path().join("codex");
        write(&dir, "auth.json", CODEX_LOGIN);
        let spec = &login_files(ProviderPlan::Codex)[0];
        let changed = Some(LoginIssue::Changed { file: "auth.json" });
        let checked = || {
            locate_login_file(&dir, spec)
                .expect("checked")
                .expect("found")
        };
        let read = |located: &LocatedFile| read_login_file(located, "auth.json");

        // Another file is moved onto the name between the check and the read.
        let located = checked();
        write(&dir, "auth.json.new", "{\"note\":\"another file\"}");
        std::fs::rename(dir.join("auth.json.new"), dir.join("auth.json")).expect("replace");
        assert_eq!(read(&located).err(), changed);
        // Checked again, the file that is there now is read.
        let located = checked();
        assert_eq!(
            read(&located).map(|bytes| bytes.len()),
            Ok("{\"note\":\"another file\"}".len())
        );

        // A link takes the file's place: it is not followed, wherever it points.
        std::fs::remove_file(dir.join("auth.json")).expect("remove");
        symlink(outside.join("auth.json"), dir.join("auth.json")).expect("link");
        assert_eq!(read(&located).err(), changed);

        // The file is gone.
        std::fs::remove_file(dir.join("auth.json")).expect("remove");
        assert_eq!(read(&located).err(), changed);

        // The whole folder is swapped for a link to another one that holds a file of the same name.
        write(&dir, "auth.json", CODEX_LOGIN);
        let located = checked();
        std::fs::rename(&dir, tmp.path().join("codex-moved")).expect("move away");
        symlink(&outside, &dir).expect("folder link");
        assert_eq!(read(&located).err(), changed);
    }

    #[test]
    fn the_login_folder_is_the_one_a_host_turn_uses() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        for (provider, folder) in [
            (ProviderPlan::Codex, ".codex"),
            (ProviderPlan::Claude, ".claude"),
            (ProviderPlan::Grok, ".grok"),
            (ProviderPlan::Gemini, ".gemini"),
        ] {
            let plain = plain_seat(provider);
            assert_eq!(
                resolve_login_dir(&plain, Some(&home)).expect("default"),
                home.join(folder)
            );
            assert_eq!(
                resolve_login_dir(&plain, None).err(),
                Some(LoginIssue::NoHostHome)
            );
            // A home folder that is not a whole path is no home folder.
            assert_eq!(
                resolve_login_dir(&plain, Some(Path::new("relative-home"))).err(),
                Some(LoginIssue::NoHostHome)
            );
            let explicit = tmp.path().join("seat");
            // why: `GEMINI_CLI_HOME` stands for the home folder, the other variables for the login folder itself
            let expected = if provider == ProviderPlan::Gemini {
                explicit.join(".gemini")
            } else {
                explicit.clone()
            };
            assert_eq!(
                resolve_login_dir(&seat(provider, &explicit), Some(&home)).expect("explicit"),
                expected
            );
        }
        // A folder that is not absolute says nothing about where the login is. The usual folder is not read in its place: that could be another account's.
        let relative = seat(ProviderPlan::Codex, Path::new("relative/dir"));
        write(&home.join(".codex"), "auth.json", CODEX_LOGIN);
        let issue = read_login(&relative, Some(&home)).expect_err("not absolute");
        assert_eq!(issue, LoginIssue::FolderNotAbsolute);
        assert!(issue.stops_turn());
        assert_eq!(issue.state(), SandboxCliLoginState::Unresolved);
        assert!(issue.fix(ProviderPlan::Codex).contains("Plans & Usage"));
    }

    #[test]
    fn the_providers_own_program_uses_its_usual_folder_and_no_other_program_does() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        let seat_for = |program: PathBuf| program_seat(ProviderPlan::Codex, program);
        let folder_of = |program: PathBuf| resolve_login_dir(&seat_for(program), Some(&home));
        let usual = || Ok(home.join(".codex"));
        let decides = |name: &str| {
            Err(LoginIssue::WrapperDecides {
                wrapper: name.to_string(),
            })
        };

        // Machine code under the provider's name, with or without an ending, is that provider's CLI.
        assert_eq!(
            folder_of(wrapper(&bin.join("plain"), "codex", COMPILED)),
            usual()
        );
        assert_eq!(
            folder_of(wrapper(&bin.join("exe"), "codex.exe", COMPILED)),
            usual()
        );
        // So are the launchers a package manager writes on Windows.
        assert_eq!(
            folder_of(wrapper(
                &bin.join("npm"),
                "codex.cmd",
                "@ECHO off\r\nSETLOCAL\r\nSET \"_prog=node\"\r\n\"%_prog%\"  \"%~dp0\\node_modules\\codex\\bin\\codex.js\" %*\r\n"
            )),
            usual()
        );
        assert_eq!(
            folder_of(wrapper(
                &bin.join("npm"),
                "codex.ps1",
                "#!/usr/bin/env pwsh\n$basedir=Split-Path $MyInvocation.MyCommand.Definition -Parent\n& \"$basedir/node\" \"$basedir/node_modules/codex/bin/codex.js\" $args\nexit $LASTEXITCODE\n"
            )),
            usual()
        );
        // And a program that is not installed here, which a turn names by its bare name.
        assert_eq!(folder_of(PathBuf::from("codex")), usual());
        // A bare name is looked for in the folders a turn searches, never in the folder the daemon runs in.
        assert!(
            Path::new("Cargo.toml").is_file(),
            "tests run in the folder of their crate"
        );
        assert_eq!(real_program(Path::new("Cargo.toml")), None);
        assert!(real_program(&bin.join("plain").join("codex")).is_some());

        // A command file under the provider's name stops being believed when it names the variable or moves the home folder, in upper case or lower.
        for (folder, body) in [
            (
                "names-it",
                "@echo off\r\nset codex_home=%USERPROFILE%\\.codex-work\r\ncodex-real %*\r\n",
            ),
            (
                "moves-home",
                "@echo off\r\nset \"userprofile=C:\\seats\\two\"\r\ncodex-real %*\r\n",
            ),
        ] {
            assert_eq!(
                folder_of(wrapper(&bin.join(folder), "codex.cmd", body)),
                decides("codex.cmd"),
                "{folder}"
            );
        }

        // A program under another name decides for itself, and its folder is never guessed. The usual folder holds a login here, which must not be taken for the wrapper's.
        write(&home.join(".codex"), "auth.json", CODEX_LOGIN);
        for (name, body) in [
            ("codex-elf", COMPILED),
            ("codex-node", "#!/usr/bin/env node\nrequire('./cli.js')\n"),
            (
                "codex-py",
                "#!/usr/bin/env python3\nos.environ['CODEX_HOME'] = pick()\n",
            ),
            (
                "codex-work.cmd",
                "@echo off\r\nset codex_home=%USERPROFILE%\\.codex-work\r\ncodex %*\r\n",
            ),
            ("codex-plain", "exec codex \"$@\"\n"),
            ("codex-zsh", "#!/bin/zsh\nexec codex \"$@\"\n"),
        ] {
            let program = wrapper(&bin, name, body);
            assert_eq!(folder_of(program.clone()), decides(name), "{name}");
            let issue = read_login(&seat_for(program), Some(&home)).expect_err("not followed");
            assert!(issue.stops_turn(), "{name}");
            assert_eq!(issue.state(), SandboxCliLoginState::Unresolved);
            assert!(issue.reason(ProviderPlan::Codex).contains(name));
            assert!(issue.fix(ProviderPlan::Codex).contains("Config dir"));
        }
        assert_eq!(folder_of(bin.join("codex-gone")), decides("codex-gone"));
        // A program that runs its command as someone else is not the CLI, whatever it is asked to run.
        assert_eq!(folder_of(PathBuf::from("sudo")), decides("sudo"));

        // The folder the account itself names is used whatever its program is.
        let pinned = LoginSeat {
            explicit_dir: Some(home.join(".codex")),
            ..seat_for(bin.join("codex-elf"))
        };
        assert_eq!(
            read_login(&pinned, Some(&home)).map(|bundle| bundle.files.len()),
            Ok(1)
        );
    }

    #[test]
    fn the_provider_is_known_by_the_name_of_its_program() {
        for (name, own) in [
            ("claude", true),
            ("claude.exe", true),
            ("Claude.CMD", true),
            ("claude-acc2", false),
            ("claude2", false),
            ("not-claude", false),
            ("codex", false),
        ] {
            assert_eq!(is_own_program(ProviderPlan::Claude, name), own, "{name}");
        }
        // The Gemini plan runs Antigravity, and the Gemini CLI is its other name.
        assert!(is_own_program(ProviderPlan::Gemini, "agy"));
        assert!(is_own_program(ProviderPlan::Gemini, "gemini"));
        assert!(!is_own_program(ProviderPlan::Codex, "gemini"));

        for (name, runner) in [
            ("sudo", true),
            ("Docker.exe", true),
            ("op", true),
            ("node", false),
            ("codex", false),
            ("sudoku", false),
        ] {
            assert_eq!(is_environment_runner(name), runner, "{name}");
        }
    }

    #[test]
    fn a_file_is_told_apart_by_how_it_begins() {
        let shell = |bash| Launcher::Shell { bash };
        for (head, kind) in [
            ("#!/bin/sh\n", shell(false)),
            ("#!/bin/bash\n", shell(true)),
            ("#! /bin/sh -eu\n", shell(false)),
            ("#!/usr/bin/env bash\n", shell(true)),
            ("#!/usr/bin/env -S bash -e\n", shell(true)),
            ("#!/bin/dash\nexec codex\n", shell(false)),
            // A first line that names what runs the file counts, whatever bytes come later.
            ("#!/bin/sh\nexec codex\n\u{0}payload", shell(false)),
            // These read other files or set variables before the first line of the script.
            ("#!/bin/bash -l\n", Launcher::Loaded),
            ("#!/bin/bash --login\n", Launcher::Loaded),
            ("#!/bin/sh -a\n", Launcher::Loaded),
            ("#!/bin/bash /etc/profile\n", Launcher::Loaded),
            ("#!/usr/bin/env -i bash\n", Launcher::Loaded),
            (
                "#!/usr/bin/env CODEX_HOME=/srv/seat bash\n",
                Launcher::Loaded,
            ),
            ("#!/bin/zsh -f\n", Launcher::Loaded),
            // Command text that is not followed line by line.
            ("#!/bin/zsh\n", Launcher::Text),
            ("#!/usr/bin/env fish\n", Launcher::Text),
            ("#!/usr/bin/env pwsh\n", Launcher::Text),
            ("#!/usr/bin/env\n", Launcher::Text),
            ("#!\n", Launcher::Text),
            ("@echo off\r\n", Launcher::Text),
            ("exec codex \"$@\"\n", Launcher::Text),
            ("", Launcher::Text),
            // Everything else is a program whose inside is not read.
            ("#!/usr/bin/env node\n", Launcher::Program),
            ("#!/usr/bin/python3\n", Launcher::Program),
            (COMPILED, Launcher::Program),
        ] {
            assert_eq!(launcher_kind(head.as_bytes()), kind, "{head:?}");
        }
        assert_eq!(launcher_kind(b"#!\xff\xfe\n"), Launcher::Text);
    }

    #[test]
    fn a_launcher_shows_by_its_text_when_it_is_a_wrapper() {
        let shown = |text: &str| shows_wrapper_evidence(text, "CODEX_HOME", false);
        for text in [
            // It names the variable, in any case and for any purpose.
            "export CODEX_HOME=/srv/seat",
            "echo \"$codex_home\"",
            // It writes a variable the home folder hangs on.
            "HOME=/srv/seat",
            "export HOME",
            ": \"${HOME:=/srv/seat}\"",
            "export XDG_CONFIG_HOME=/srv/config",
            "set USERPROFILE=C:\\seat",
            "$env:USERPROFILE = 'C:\\seat'",
            // It loads shell code that is not in the file.
            "source ~/.seatrc",
            ". ./seat.env",
            "if [ -f ./seat.env ]; then . ./seat.env; fi",
            "pick() { . ./seat.env; }",
            "eval \"$(tool env)\"",
            // It declares variables whose names are filled in when it runs.
            "export $(cat seat.env)",
            "export `cat seat.env`",
            "export \"$name=$value\"",
            "export -- \"$pair\"",
            "export SEAT_$kind=/srv/seat",
            "declare -x \"$name=$value\"",
            "env $(cat seat.env) codex-real",
            "exec env -S \"$(cat seat.env)\" codex-real",
            "export LABEL=\"a b\" $pair",
            "export KEPT=\"${KEPT:-x}\" $(cat seat.env)",
            "export PATH=$(dirname \"$0\"):$PATH $pair",
            "export \\\n  \"$pair\"",
            // It hands the CLI to a program that runs it as someone else, somewhere else, or with variables of its own.
            "exec sudo -u agent codex-real \"$@\"",
            "if [ -n \"$BOXED\" ]; then docker run --rm image codex; fi",
            "exec env LANG=C op run -- codex-real \"$@\"",
            "exec /usr/bin/firejail --private codex-real",
            // A program that switches users counts wherever it is named, as a launcher may keep it in a variable.
            "RUN_AS=\"${AGENT_SUDO:-sudo}\"",
            "exec \"$RUN\" --as agent -- doas codex-real",
            // Quotes are not followed, so a word in a string counts as well. That errs towards calling it a wrapper.
            "echo \"see the source of this file\"",
        ] {
            assert!(shown(text), "{text}");
        }
        for text in [
            // Reading the home folder moves nothing.
            "echo $HOME",
            "cd \"${HOME}/work\"",
            "echo ${HOME:-/root}",
            "echo %USERPROFILE%",
            "Write-Host $env:USERPROFILE\\bin",
            "test -f \"$HOME/.codexrc\" && echo found",
            "JAVA_HOME=/opt/java",
            // A value may be filled in when the script runs. A name may not.
            "export PATH=\"$HOME/bin:$PATH\"",
            "export NODE_OPTIONS=\"--max-old-space-size=4096 $NODE_OPTIONS\"",
            "export NODE_PATH=$(npm root -g)",
            "export NODE_PATH=`npm root -g`",
            "export PATH=$(dirname \"$0\"):$PATH",
            "export SELF=\"$(cd \"$(dirname \"$0\")\" && pwd)/lib\"",
            "export LANG LC_ALL",
            "readonly SELF=\"$0\"",
            "local dir=\"$1\"",
            "env LANG=C node cli.js \"$@\"",
            "env -u NODE_OPTIONS node cli.js",
            // What a launcher usually holds.
            "basedir=$(dirname \"$(echo \"$0\" | sed -e 's,\\\\,/,g')\")",
            "case \"$1\" in login) shift ;; esac",
            "exec \"$basedir/node\" \"$basedir/cli.js\" \"$@\"",
            "# never start this with sudo",
            "echo docker",
            "pseudo=1",
            "SUDO_ASKPASS=/bin/false",
        ] {
            assert!(!shown(text), "{text}");
        }
        // Command files do not tell upper case from lower case in a variable's name; a shell script does.
        let lower = "set userprofile=C:\\seat";
        assert!(shows_wrapper_evidence(lower, "CODEX_HOME", true));
        assert!(!shown(lower));
        assert!(!shown("home=$(cd \"$(dirname \"$0\")/..\" && pwd)"));
    }

    #[cfg(unix)]
    #[test]
    fn a_wrapper_that_sets_the_login_folder_is_followed_without_being_run() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let work = home.join(".claude-work");
        write(&work, ".credentials.json", CLAUDE_LOGIN);
        let bin = tmp.path().join("bin");
        let marker = tmp.path().join("was-run");
        let script = format!(
            "#!/bin/sh\n# picks the work profile\nexport CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\ntouch {}\nexec claude \"$@\"\n",
            marker.display()
        );
        let seat = program_seat(ProviderPlan::Claude, wrapper(&bin, "claude-work", &script));
        assert_eq!(
            resolve_login_dir(&seat, Some(&home)).expect("wrapper"),
            work
        );
        let bundle = read_login(&seat, Some(&home)).expect("login");
        assert_eq!(&bundle.files[0].bytes[..], CLAUDE_LOGIN.as_bytes());
        assert!(!marker.exists(), "the wrapper is read, never started");
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_an_account_names_stands_unless_its_program_is_shown_to_pick_another() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let named = tmp.path().join("named");
        let bin = tmp.path().join("bin");
        let folder_for = |name: &str, script: &str| {
            let seat = LoginSeat {
                explicit_dir: Some(named.clone()),
                ..program_seat(ProviderPlan::Claude, wrapper(&bin, name, script))
            };
            resolve_login_dir(&seat, Some(&home))
        };
        // A wrapper that keeps what it is handed runs the CLI in the account's folder.
        assert_eq!(
            folder_for(
                "claude-keeps",
                "#!/bin/sh\nexport CLAUDE_CONFIG_DIR=\"${CLAUDE_CONFIG_DIR:-$HOME/.claude-work}\"\nexec claude \"$@\"\n"
            ),
            Ok(named.clone())
        );
        assert_eq!(
            folder_for("claude-plain", "#!/bin/sh\nexec claude \"$@\"\n"),
            Ok(named.clone())
        );
        // One that sets the folder whatever it is handed runs the CLI in its own, so that is where the login is.
        assert_eq!(
            folder_for(
                "claude-own",
                "#!/bin/sh\nexport CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude \"$@\"\n"
            ),
            Ok(home.join(".claude-work"))
        );
        // One that cannot be followed is not second-guessed: naming the folder is how an account settles it.
        for script in [
            "#!/bin/bash\nTOOL=\"$(basename \"$0\")\"\nif [ -z \"${CLAUDE_CONFIG_DIR:-}\" ]; then export CLAUDE_CONFIG_DIR=\"$HOME/.claude-${TOOL#claude-acc}\"; fi\nexec claude \"$@\"\n",
            "#!/usr/bin/env python3\nimport os\n",
            "",
        ] {
            assert_eq!(
                folder_for("claude-acc2", script),
                Ok(named.clone()),
                "{script}"
            );
        }
    }

    /// Where a script leaves a Claude wrapper's variable, started by bash with the variable unset and the home `/home/op`.
    #[cfg(unix)]
    fn followed(script: &str) -> Option<ScriptEnd> {
        follow_script(
            script,
            true,
            "CLAUDE_CONFIG_DIR",
            Some(Path::new("/home/op")),
            None,
        )
    }

    #[cfg(unix)]
    fn ends(value: Option<&str>, program: EndProgram) -> Option<ScriptEnd> {
        Some(ScriptEnd {
            value: value.map(str::to_string),
            program,
        })
    }

    /// A program a script names without a folder, and whether the script changed `PATH` before.
    #[cfg(unix)]
    fn named(name: &str, path_changed: bool) -> EndProgram {
        EndProgram::Name {
            name: name.to_string(),
            path_changed,
        }
    }

    #[cfg(unix)]
    #[test]
    fn straight_line_scripts_are_followed_to_the_program_they_end_in() {
        let work = Some("/home/op/.claude-work");
        for script in [
            "export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=${HOME}/.claude-work\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=~/.claude-work; exec claude \"$@\"",
            "export CLAUDE_CONFIG_DIR='/home/op/.claude-work'\nclaude \"$@\"\n",
            "CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexport CLAUDE_CONFIG_DIR\nexec claude \"$@\"\n",
            "CLAUDE_CONFIG_DIR=~/.claude-work\nexport CLAUDE_CONFIG_DIR\nexec claude \"$@\"\n",
            "set -a\nCLAUDE_CONFIG_DIR=$HOME/.claude-work\nexec claude \"$@\"\n",
            "set -eu\nCLAUDE_CONFIG_DIR=\"$HOME/.claude-work\" exec claude \"$@\"\n",
            "exec env CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\" claude \"$@\"\n",
            "exec /usr/bin/env CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\" claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"${CLAUDE_CONFIG_DIR:-$HOME/.claude-work}\"\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"${CLAUDE_CONFIG_DIR-${HOME}/.claude-work}\"\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=/tmp/first\nexport CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude \"$@\" 2>>/tmp/log\n",
            "export OTHER=1 \\\n  CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude \"$@\"\n",
        ] {
            assert_eq!(
                followed(script),
                ends(work, named("claude", false)),
                "{script}"
            );
        }
        // The program a script ends in is known by its whole path when it is written as one.
        assert_eq!(
            followed(
                "export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nmkdir -p /tmp/claude-logs\nexec \"/opt/claude/bin/claude\" \"$@\"\n"
            ),
            ends(
                work,
                EndProgram::Path(PathBuf::from("/opt/claude/bin/claude"))
            )
        );
        assert_eq!(
            followed("exec ~/.local/bin/claude --verbose \"$@\"\n"),
            ends(
                None,
                EndProgram::Path(PathBuf::from("/home/op/.local/bin/claude"))
            )
        );
        // A script that leaves the variable alone hands on what it was started with.
        for script in [
            "exec claude \"$@\"\n",
            "# CLAUDE_CONFIG_DIR is left alone\nexec claude \"$@\"\n",
            "export NOT_CLAUDE_CONFIG_DIR=/x\nexport CLAUDE_CONFIG_DIR_OLD=/y\nexec claude \"$@\"\n",
            "echo \"using $CLAUDE_CONFIG_DIR\"\nexec claude \"$@\"\n",
            "export HTTPS_PROXY=http://proxy.example:3128\nclaude --verbose \"$@\"\n",
        ] {
            assert_eq!(
                followed(script),
                ends(None, named("claude", false)),
                "{script}"
            );
            assert_eq!(
                follow_script(
                    script,
                    true,
                    "CLAUDE_CONFIG_DIR",
                    Some(Path::new("/home/op")),
                    Some("/srv/handed")
                ),
                ends(Some("/srv/handed"), named("claude", false)),
                "{script}"
            );
        }
        // A value the script was started with is in its environment already, so a plain assignment replaces it for the CLI.
        assert_eq!(
            follow_script(
                "CLAUDE_CONFIG_DIR=/srv/other\nexec claude \"$@\"\n",
                true,
                "CLAUDE_CONFIG_DIR",
                Some(Path::new("/home/op")),
                Some("/srv/handed")
            ),
            ends(Some("/srv/other"), named("claude", false))
        );
        // Once the script has changed `PATH`, where the shell finds a bare name is not known.
        for script in [
            "export PATH=\"/opt/tools:$PATH\"\nexec claude \"$@\"\n",
            "PATH=/opt/tools:$PATH\nexec claude \"$@\"\n",
            "PATH=/opt/tools exec claude \"$@\"\n",
            "exec env PATH=/opt/tools claude \"$@\"\n",
        ] {
            assert_eq!(
                followed(script),
                ends(None, named("claude", true)),
                "{script}"
            );
        }
        // Neither is a path that is not whole, a name put together when the script runs, or a script that starts nothing.
        for script in [
            "exec ./bin/claude \"$@\"\n",
            "exec bin/claude \"$@\"\n",
            "exec \"$REAL_BIN\" \"$@\"\n",
            "exec \"$(command -v claude)\" \"$@\"\n",
            "exec /opt/*/claude \"$@\"\n",
            "exec /opt/{a,b}/claude \"$@\"\n",
            "export HTTPS_PROXY=http://proxy.example:3128\n",
            "",
        ] {
            assert_eq!(
                followed(script),
                ends(None, EndProgram::NotKnown),
                "{script}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_script_that_decides_at_run_time_is_not_followed() {
        for script in [
            // The shape of a wrapper that serves several accounts under several names.
            "TOOL=\"$(basename \"$0\")\"\nACC=\"${TOOL#claude-acc}\"\nexport CLAUDE_CONFIG_DIR=\"$HOME/.claude-$ACC\"\nexec claude \"$@\"\n",
            "ACC=1\nexport CLAUDE_CONFIG_DIR=\"$HOME/.claude-$ACC\"\nexec claude \"$@\"\n",
            "if [ -d \"$HOME/.claude-a\" ]; then\n  export CLAUDE_CONFIG_DIR=\"$HOME/.claude-a\"\nfi\nexec claude \"$@\"\n",
            "if [ -z \"${CLAUDE_CONFIG_DIR:-}\" ]; then\n  export CLAUDE_CONFIG_DIR=\"$HOME/.claude-acc$ACC_NUM\"\nfi\nexec \"$REAL_BIN\" \"$@\"\n",
            "[ -n \"$ALT\" ] && export CLAUDE_CONFIG_DIR=/alt\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=`cat /etc/claude-dir`\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"$(cat /etc/claude-dir)\"\nexec claude \"$@\"\n",
            ": \"${CLAUDE_CONFIG_DIR:=$HOME/.claude-work}\"\nexport CLAUDE_CONFIG_DIR\nexec claude \"$@\"\n",
            "CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nunset CLAUDE_CONFIG_DIR\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\n. \"$HOME/.claude-env\"\nexec claude \"$@\"\n",
            "eval \"export CLAUDE_CONFIG_DIR=$HOME/.claude-work\"\nexec claude \"$@\"\n",
            "CLAUDE_CONFIG_DIR=/one claude --version\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR+=/more\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"$CLAUDE_CONFIG_DIR\"\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\nexec claude\n",
            "read CLAUDE_CONFIG_DIR < /etc/claude-dir\nexport CLAUDE_CONFIG_DIR\nexec claude \"$@\"\n",
            "exec claude CLAUDE_CONFIG_DIR=/x\n",
            "exec claude \"CLAUDE_CONFIG_DIR=/x\"\n",
            "export -n CLAUDE_CONFIG_DIR=/x\nexec claude \"$@\"\n",
            "command export CLAUDE_CONFIG_DIR=/x\nexec claude \"$@\"\n",
            "exec 2>>/tmp/log\nexport CLAUDE_CONFIG_DIR=/x\nexec claude \"$@\"\n",
            // A word that is quoted, or put together when the script runs, may export anything.
            "export \"CLAUDE_CONFIG_DIR=$HOME/.claude-work\"\nexec claude \"$@\"\n",
            "export $(cat /etc/claude-env)\nexec claude \"$@\"\n",
            "export \"$NAME=$VALUE\"\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=$HOME/.claude-{a,b}\nexec claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=$HOME/.claude-*\nexec claude \"$@\"\n",
            // Moving the home folder moves the usual login folder of every CLI.
            "export HOME=/srv/seat2\nexec claude \"$@\"\n",
            "HOME=/srv/seat2 exec claude \"$@\"\n",
            "HOME=/srv/seat2\nexec claude \"$@\"\n",
            "exec env HOME=/srv/seat2 claude \"$@\"\n",
            ": \"${HOME:=/srv/seat2}\"\nexec claude \"$@\"\n",
            "exec claude HOME=/srv/seat2\n",
            "export XDG_CONFIG_HOME=/srv/config\nexec claude \"$@\"\n",
            "USERPROFILE=/srv/seat2 exec claude \"$@\"\n",
            // Other shell code, or something that runs after the CLI.
            ". \"$HOME/.profile-extra\"\nexec claude \"$@\"\n",
            "source /etc/claude-env\nexec claude \"$@\"\n",
            "if true; then echo hi; fi\nexec claude \"$@\"\n",
            "command claude \"$@\"\n",
            "exec -a claude /opt/other/bin/tool \"$@\"\n",
            "exec 2>>/tmp/log\nexec claude \"$@\"\n",
            "run() { claude \"$@\"; }\nrun \"$@\"\n",
            "claude \"$@\"\nexport CLAUDE_CONFIG_DIR=/late\n",
        ] {
            assert_eq!(followed(script), None, "{script}");
        }
        // Without a home folder, a value that needs one cannot be told either.
        assert_eq!(
            follow_script(
                "export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude\n",
                true,
                "CLAUDE_CONFIG_DIR",
                None,
                None
            ),
            None
        );
        // A home folder with a blank in it stays one word only inside double quotes.
        let spaced = Path::new("/home/an op");
        let with_home = |script: &str| {
            follow_script(script, true, "CLAUDE_CONFIG_DIR", Some(spaced), None)
                .and_then(|end| end.value)
        };
        assert_eq!(
            with_home("export CLAUDE_CONFIG_DIR=\"$HOME/.claude-work\"\nexec claude\n"),
            Some("/home/an op/.claude-work".to_string())
        );
        assert_eq!(
            with_home("export CLAUDE_CONFIG_DIR=$HOME/.claude-work\nexec claude\n"),
            None
        );
        // Only bash is known to replace a `~` in what `export` and `env` are given; `sh` may be a shell that leaves it.
        for script in [
            "export CLAUDE_CONFIG_DIR=~/.claude-work\nexec claude \"$@\"\n",
            "exec env CLAUDE_CONFIG_DIR=~/.claude-work claude \"$@\"\n",
            "export CLAUDE_CONFIG_DIR=\"${CLAUDE_CONFIG_DIR:-~/.claude-work}\"\nexec claude \"$@\"\n",
        ] {
            assert_eq!(
                follow_script(
                    script,
                    false,
                    "CLAUDE_CONFIG_DIR",
                    Some(Path::new("/home/op")),
                    None
                ),
                None,
                "{script}"
            );
        }
    }

    /// What a turn's program leaves in the Codex variable, with `HOME` at `/home/op` and the given folders to look for programs in.
    #[cfg(unix)]
    fn codex_home_of(program: &Path, search_path: &[PathBuf]) -> WrapperHome {
        wrapper_home(
            ProviderPlan::Codex,
            program,
            "CODEX_HOME",
            Some(Path::new("/home/op")),
            search_path,
            None,
        )
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_followed_from_wrapper_to_wrapper_until_the_cli() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin = tmp.path().join("bin");
        let path_dir = tmp.path().join("on-path");
        let real_dir = tmp.path().join("real");
        let real = wrapper(&real_dir, "codex", COMPILED);
        let sets = |folder: &str| WrapperHome::Sets(folder.to_string());
        let hands_to = |program: &Path| format!("#!/bin/sh\nexec {} \"$@\"\n", program.display());

        // A wrapper under the provider's own name is still a wrapper: the one that ends in it gets the folder that one sets.
        let seat2 = wrapper(
            &path_dir,
            "codex",
            &format!(
                "#!/bin/sh\nexport CODEX_HOME=/srv/seat2\nexec {} \"$@\"\n",
                real.display()
            ),
        );
        let by_path = wrapper(&bin, "codex-by-path", &hands_to(&seat2));
        assert_eq!(codex_home_of(&by_path, &[]), sets("/srv/seat2"));
        // The same by name alone: the first `codex` on the search path is the one that runs.
        let by_name = wrapper(&bin, "codex-by-name", "#!/bin/sh\nexec codex \"$@\"\n");
        let wrapper_first = [tmp.path().join("empty"), path_dir.clone(), real_dir.clone()];
        assert_eq!(codex_home_of(&by_name, &wrapper_first), sets("/srv/seat2"));
        // With the real program first on the search path, the usual folder it is.
        let real_first = [real_dir.clone(), path_dir];
        assert_eq!(codex_home_of(&by_name, &real_first), WrapperHome::Unset);
        // A file that may not be run is not what a shell finds.
        let not_run = tmp.path().join("not-run");
        write(
            &not_run,
            "codex",
            "#!/bin/sh\nexport CODEX_HOME=/srv/never\nexec true\n",
        );
        assert_eq!(
            codex_home_of(&by_name, &[not_run, real_dir.clone()]),
            WrapperHome::Unset
        );
        // A search path entry that is not a whole path means the folder the script happens to be started in.
        assert_eq!(
            codex_home_of(&by_name, &[PathBuf::from("."), real_dir]),
            WrapperHome::Decides
        );
        // Once a script has changed `PATH`, the `codex` it names may be any program.
        let moved = wrapper(
            &bin,
            "codex-moved",
            "#!/bin/sh\nexport PATH=/opt/tools:$PATH\nexec codex \"$@\"\n",
        );
        assert_eq!(codex_home_of(&moved, &real_first), WrapperHome::Decides);

        // What an outer wrapper sets reaches an inner one, which may keep it or replace it.
        let keeps = wrapper(
            &bin,
            "codex-keeps",
            &format!(
                "#!/bin/sh\nexport CODEX_HOME=\"${{CODEX_HOME:-/srv/fallback}}\"\nexec {} \"$@\"\n",
                real.display()
            ),
        );
        let outer = |name: &str, inner: &Path| {
            wrapper(
                &bin,
                name,
                &format!(
                    "#!/bin/sh\nexport CODEX_HOME=/srv/outer\nexec {} \"$@\"\n",
                    inner.display()
                ),
            )
        };
        assert_eq!(codex_home_of(&keeps, &[]), sets("/srv/fallback"));
        assert_eq!(
            codex_home_of(&outer("codex-outer-keeps", &keeps), &[]),
            sets("/srv/outer")
        );
        assert_eq!(
            codex_home_of(&outer("codex-outer-replaced", &seat2), &[]),
            sets("/srv/seat2")
        );

        // A link under another name to a wrapper that goes by the provider's name is still that wrapper.
        let link = bin.join("codex-linked");
        symlink(&seat2, &link).expect("link");
        assert_eq!(codex_home_of(&link, &[]), sets("/srv/seat2"));
        // A link under another name to the provider's own program is that program.
        let stable = bin.join("codex-stable");
        symlink(&real, &stable).expect("link");
        assert_eq!(codex_home_of(&stable, &[]), WrapperHome::Unset);
        // So is a link under the provider's name to a program with a name of its own, as a version manager keeps it.
        let versioned = wrapper(&tmp.path().join("versions"), "2.1.358", COMPILED);
        let linked_dir = tmp.path().join("linked");
        std::fs::create_dir_all(&linked_dir).expect("folder");
        symlink(&versioned, linked_dir.join("codex")).expect("link");
        assert_eq!(
            codex_home_of(&linked_dir.join("codex"), &[]),
            WrapperHome::Unset
        );

        // A launcher under the provider's name that ends in a language runtime is still that provider's CLI. The same script under another name says nothing about which CLI it starts.
        let runtime = [tmp.path().join("runtime")];
        wrapper(&runtime[0], "node", COMPILED);
        let script = "#!/bin/sh\nexec node /opt/codex/cli.js \"$@\"\n";
        let own_script = wrapper(&tmp.path().join("script"), "codex", script);
        assert_eq!(codex_home_of(&own_script, &runtime), WrapperHome::Unset);
        let other_script = wrapper(&bin, "codex-script", script);
        assert_eq!(codex_home_of(&other_script, &runtime), WrapperHome::Decides);

        // A launcher that hands the CLI to a program which runs it as someone else, or with variables of its own, is not believed under any name.
        for (folder, script) in [
            ("as-user", "#!/bin/sh\nexec sudo -u agent codex \"$@\"\n"),
            (
                "boxed",
                "#!/bin/sh\nexec /usr/bin/docker run --rm image codex \"$@\"\n",
            ),
            (
                "secrets",
                "#!/bin/sh\nexport PATH=/opt/tools:$PATH\nexec op run -- codex \"$@\"\n",
            ),
        ] {
            let own = wrapper(&tmp.path().join(folder), "codex", script);
            assert_eq!(
                codex_home_of(&own, &real_first),
                WrapperHome::Decides,
                "{folder}"
            );
        }

        // Wrappers that hand over to each other in a circle, or one after another without end, are not followed for ever.
        let ping = bin.join("codex-ping");
        let pong = bin.join("codex-pong");
        wrapper(&bin, "codex-ping", &hands_to(&pong));
        wrapper(&bin, "codex-pong", &hands_to(&ping));
        assert_eq!(codex_home_of(&ping, &[]), WrapperHome::Decides);
        let circle = tmp.path().join("circle");
        let own_circle = wrapper(&circle, "codex", "#!/bin/sh\nexec codex \"$@\"\n");
        assert_eq!(codex_home_of(&own_circle, &[circle]), WrapperHome::Decides);
        // The CLI itself counts as one of the programs that are followed.
        let mut next = real.clone();
        for step in 1..MAX_WRAPPER_HOPS {
            next = wrapper(&bin, &format!("codex-step-{step}"), &hands_to(&next));
        }
        assert_eq!(
            codex_home_of(&next, &[]),
            WrapperHome::Unset,
            "as many programs as are followed"
        );
        let one_more = wrapper(&bin, "codex-step-more", &hands_to(&next));
        assert_eq!(codex_home_of(&one_more, &[]), WrapperHome::Decides);

        // A folder that is not a whole path depends on where the CLI is started.
        let relative = wrapper(
            &bin,
            "codex-relative",
            &format!(
                "#!/bin/sh\nexport CODEX_HOME=relative/dir\nexec {} \"$@\"\n",
                real.display()
            ),
        );
        assert_eq!(codex_home_of(&relative, &[]), WrapperHome::Decides);
    }

    #[cfg(unix)]
    #[test]
    fn which_program_a_seat_runs_decides_how_far_it_is_believed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let bin = tmp.path().join("bin");
        // A program that is not installed, in a place that is certain to be empty.
        let absent = tmp.path().join("absent");
        let sets_it =
            "#!/usr/bin/env bash\nexport CODEX_HOME=\"$HOME/.codex-work\"\nexec codex \"$@\"\n";
        let seat_for = |program: PathBuf| program_seat(ProviderPlan::Codex, program);
        let folder_of = |program: PathBuf| resolve_login_dir(&seat_for(program), Some(&home));
        let decides = |name: &str| {
            Err(LoginIssue::WrapperDecides {
                wrapper: name.to_string(),
            })
        };

        // A small shell script that sets the folder and ends in the provider's own program is followed, under any name.
        assert_eq!(
            folder_of(wrapper(&bin, "codex-work", sets_it)),
            Ok(home.join(".codex-work"))
        );
        assert_eq!(
            folder_of(wrapper(&bin.join("shadow"), "codex", sets_it)),
            Ok(home.join(".codex-work")),
            "a wrapper that hides the real program under its name"
        );
        // One that leaves the variable alone and ends in the provider's own program uses the usual folder.
        assert_eq!(
            folder_of(wrapper(
                &bin,
                "codex-shim",
                &format!(
                    "#!/bin/sh\nexec {} \"$@\"\n",
                    absent.join("codex").display()
                )
            )),
            Ok(home.join(".codex"))
        );

        // A launcher under the provider's own name uses the usual folder, whether or not it can be followed line by line.
        let version_manager = format!(
            "#!/bin/sh\nexec {} exec codex \"$@\"\n",
            absent.join("asdf").display()
        );
        for (folder, body) in [
            (
                "node",
                "#!/usr/bin/env node\nprocess.env.CODEX_HOME || require('./cli.js')\n",
            ),
            ("version-manager", version_manager.as_str()),
            ("runtime", "#!/bin/sh\nexec node /opt/codex/cli.js \"$@\"\n"),
            (
                "nix",
                "#!/bin/bash -e\nif true; then export PATH=/nix/bin:$PATH; fi\nexec -a \"$0\" /nix/store/abc/bin/.codex-wrapped \"$@\"\n",
            ),
            (
                "pnpm",
                "#!/bin/sh\nbasedir=$(dirname \"$(echo \"$0\" | sed -e 's,\\\\,/,g')\")\n\ncase `uname` in\n    *CYGWIN*|*MINGW*|*MSYS*)\n        if command -v cygpath > /dev/null 2>&1; then\n            basedir=`cygpath -w \"$basedir\"`\n        fi\n    ;;\nesac\n\nif [ -z \"$NODE_PATH\" ]; then\n  export NODE_PATH=\"/opt/pnpm/global/5/node_modules\"\nelse\n  export NODE_PATH=\"/opt/pnpm/global/5/node_modules:$NODE_PATH\"\nfi\nif [ -x \"$basedir/node\" ]; then\n  exec \"$basedir/node\"  \"$basedir/global/5/node_modules/codex/bin/codex.js\" \"$@\"\nelse\n  exec node  \"$basedir/global/5/node_modules/codex/bin/codex.js\" \"$@\"\nfi\n",
            ),
            (
                "nodenv",
                "#!/usr/bin/env bash\nset -e\n[ -n \"$NODENV_DEBUG\" ] && set -x\n\nprogram=\"${0##*/}\"\nif [ \"$program\" = \"node\" ]; then\n  for arg; do\n    case \"$arg\" in\n    -e* | -- ) break ;;\n    */* )\n      if [ -f \"$arg\" ]; then\n        export NODENV_DIR=\"${arg%/*}\"\n        break\n      fi\n      ;;\n    esac\n  done\nfi\n\nexport NODENV_ROOT=\"/opt/nodenv\"\nexec \"/opt/nodenv/libexec/nodenv\" exec \"$program\" \"$@\"\n",
            ),
            (
                "zsh",
                "#!/bin/zsh\nprint -u2 \"starting in $HOME\"\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "comment",
                "#!/bin/sh\n# works under docker too\nif true; then :; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
        ] {
            assert_eq!(
                folder_of(wrapper(&bin.join(folder), "codex", body)),
                Ok(home.join(".codex")),
                "{folder}"
            );
        }

        // It stops being believed when its text shows it to be a wrapper: it names the variable, moves the home folder, loads code or variables that are not in the file, or hands the CLI to a program that runs it as someone else.
        for (folder, body) in [
            (
                "names-it",
                "#!/bin/sh\nif [ -n \"$CODEX_HOME\" ]; then echo custom; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "sources",
                "#!/bin/sh\n. /etc/codex-env\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "sources-bash",
                "#!/bin/bash\nif [ -f ~/.codexrc ]; then source ~/.codexrc; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "evals",
                "#!/bin/sh\nif command -v direnv >/dev/null; then eval \"$(direnv export bash)\"; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "env-file",
                "#!/bin/sh\n[ -f .env ] && export $(grep -v '^#' .env | xargs)\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "env-loop",
                "#!/bin/bash\nwhile IFS='=' read -r name value; do export \"$name=$value\"; done < /etc/seat.env\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "env-backtick",
                "#!/bin/sh\nif true; then export `cat /etc/seat.env`; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "env-command",
                "#!/bin/sh\nif true; then exec env $(cat /etc/seat.env) /opt/codex/bin/codex \"$@\"; fi\n",
            ),
            (
                "moves-home",
                "#!/bin/sh\nexport HOME=/srv/seat2\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "moves-home-later",
                "#!/bin/sh\nif [ -d /srv/seat2 ]; then HOME=/srv/seat2; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "boxed",
                "#!/bin/sh\nif [ -n \"$BOXED\" ]; then exec firejail --private /opt/codex/bin/codex \"$@\"; fi\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "as-user",
                "#!/bin/sh\nexec sudo -u agent /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "login-shell",
                "#!/bin/bash -l\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "env-in-first-line",
                "#!/usr/bin/env -S CODEX_HOME=/srv/seat2 bash\nexec /opt/codex/bin/codex \"$@\"\n",
            ),
            (
                "fish",
                "#!/usr/bin/fish\nset -x CODEX_HOME /srv/seat2\nexec /opt/codex/bin/codex $argv\n",
            ),
            (
                "powershell-source",
                "#!/usr/bin/env pwsh\n. $PSScriptRoot/seat.ps1\n& codex-real @args\n",
            ),
        ] {
            assert_eq!(
                folder_of(wrapper(&bin.join(folder), "codex", body)),
                decides("codex"),
                "{folder}"
            );
        }

        // A script under another name is only believed when it is followed to the provider's own program.
        let long = format!(
            "#!/bin/sh\nexport CODEX_HOME=\"$HOME/.codex-work\"\n{}exec codex \"$@\"\n",
            "# padding\n".repeat(MAX_WRAPPER_SCRIPT_BYTES / 8)
        );
        for (name, body) in [
            ("codex-long", long.as_str()),
            ("codex-chain", "#!/bin/sh\nexec codex-inner \"$@\"\n"),
            (
                "codex-runtime",
                "#!/bin/sh\nexec node /opt/codex/cli.js \"$@\"\n",
            ),
            (
                "codex-sourced",
                "#!/bin/sh\n. /etc/codex-env\nexec codex \"$@\"\n",
            ),
            (
                "codex-moves-home",
                "#!/bin/sh\nexport HOME=/srv/seat2\nexec codex \"$@\"\n",
            ),
            (
                "codex-quoted",
                "#!/bin/sh\nexport \"CODEX_HOME=$HOME/.codex-work\"\nexec codex \"$@\"\n",
            ),
        ] {
            assert_eq!(
                folder_of(wrapper(&bin, name, body)),
                decides(name),
                "{name}"
            );
        }
        // An overlong launcher is not read to its end, so nothing is known about it under any name.
        assert_eq!(
            folder_of(wrapper(
                &bin.join("long"),
                "codex",
                &long.replace("CODEX_HOME", "OTHER")
            )),
            decides("codex")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_gemini_wrapper_names_the_home_above_the_login_folder() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let seat = program_seat(
            ProviderPlan::Gemini,
            wrapper(
                &tmp.path().join("bin"),
                "gemini-work",
                "#!/bin/sh\nexport GEMINI_CLI_HOME=\"$HOME/work\"\nexec gemini \"$@\"\n",
            ),
        );
        assert_eq!(
            resolve_login_dir(&seat, Some(&home)).expect("wrapper"),
            home.join("work").join(".gemini")
        );
    }

    #[test]
    fn what_is_said_about_a_login_never_holds_a_path_or_its_content() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("private-folder-name");
        write(&dir, "auth.json", &"z".repeat(300 * 1024));
        let issue = read_login(&seat(ProviderPlan::Codex, &dir), None).expect_err("too large");
        let err = issue.to_error(ProviderPlan::Codex);
        for text in [
            issue.reason(ProviderPlan::Codex),
            issue.fix(ProviderPlan::Codex),
            err.message,
            err.hint,
            format!("{issue:?}"),
        ] {
            assert!(!text.contains("private-folder-name"), "{text}");
            assert!(!text.contains("zzzz"), "{text}");
        }

        write(&dir, "auth.json", CODEX_LOGIN);
        let bundle = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");
        let shown = format!("{bundle:?}");
        assert!(!shown.contains("synthetic"), "{shown}");
        assert!(shown.contains(".codex/auth.json"), "{shown}");

        // A program that decides for itself is named by its file name alone, and what to do about it fits the provider.
        let wrapper_issue = resolve_login_dir(
            &program_seat(
                ProviderPlan::Codex,
                tmp.path().join("private-folder-name").join("seat-switcher"),
            ),
            Some(tmp.path()),
        )
        .expect_err("decides");
        let reason = wrapper_issue.reason(ProviderPlan::Codex);
        assert!(reason.starts_with("`seat-switcher` may pick"), "{reason}");
        assert!(!reason.contains("private-folder-name"), "{reason}");
        assert!(
            wrapper_issue
                .fix(ProviderPlan::Codex)
                .contains("Config dir")
        );
        // why: a turn hands a Gemini account's program no folder, so there is no setting to send anyone to
        let gemini_fix = wrapper_issue.fix(ProviderPlan::Gemini);
        assert!(!gemini_fix.contains("Config dir"), "{gemini_fix}");
        assert!(gemini_fix.contains("sync off"), "{gemini_fix}");
    }

    #[test]
    fn an_error_that_quotes_a_login_is_scrubbed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex");
        let login = "{\"tokens\":{\"access\":\"synthetic-access-value-for-tests\",\"refresh\":\"synthetic-refresh-value-for-tests\"},\"kind\":\"chat\"}";
        write(&dir, "auth.json", login);
        let bundle = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");

        let quoted = format!("HTTP 500: could not store {login}");
        let clean = bundle.scrub(&quoted);
        assert!(
            !clean.contains("synthetic-access-value-for-tests"),
            "{clean}"
        );
        assert!(
            !clean.contains("synthetic-refresh-value-for-tests"),
            "{clean}"
        );
        assert!(clean.starts_with("HTTP 500: could not store"), "{clean}");

        let encoded = base64::engine::general_purpose::STANDARD.encode(login);
        let echoed = format!("driver said: bad request {{\"content_b64\":\"{encoded}\"}} (exit 2)");
        let clean = bundle.scrub(&echoed);
        assert!(!clean.contains(&encoded[..24]), "{clean}");
        assert!(clean.ends_with("(exit 2)"), "{clean}");

        let plain = "HTTP 403: the token of this profile may not write files";
        assert_eq!(bundle.scrub(plain), plain);
    }

    #[test]
    fn a_piece_of_a_login_is_scrubbed_wherever_it_was_cut() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("codex");
        // Question marks in threes make the two base64 alphabets differ, so each is put to the test.
        let login = "{\"note\":\"synthetic???login???for???tests???with???marks???inside\"}";
        write(&dir, "auth.json", login);
        let bundle = read_login(&seat(ProviderPlan::Codex, &dir), None).expect("login");

        // A provider that cuts its answer quotes the beginning of what it was sent, another one a piece from the middle or the end.
        for piece in [&login[..40], &login[20..55], &login[login.len() - 20..]] {
            let clean = bundle.scrub(&format!("HTTP 413: body too large: {piece} (cut)"));
            assert_eq!(
                clean,
                format!("HTTP 413: body too large: {SCRUBBED} (cut)"),
                "{piece}"
            );
        }
        // A piece too short to tell anyone anything is left, so an ordinary message stays readable.
        let short = format!(
            "HTTP 400: unexpected token near {}",
            &login[..MIN_SCRUBBED_PIECE - 1]
        );
        assert_eq!(bundle.scrub(&short), short);

        // The same holds for the login written as base64, in either alphabet, whole or cut.
        let standard = base64::engine::general_purpose::STANDARD.encode(login);
        let url_safe = base64::engine::general_purpose::URL_SAFE.encode(login);
        assert_ne!(standard, url_safe);
        for encoded in [&standard, &url_safe] {
            for piece in [
                &encoded[..],
                &encoded[5..45],
                &encoded[encoded.len() - 24..],
            ] {
                let clean = bundle.scrub(&format!(
                    "bad request {{\"content_b64\":\"{piece}\"}} (exit 2)"
                ));
                assert_eq!(
                    clean,
                    format!("bad request {{\"content_b64\":\"{SCRUBBED}\"}} (exit 2)"),
                    "{piece}"
                );
            }
        }
        // Characters of more than one byte around a piece stay whole.
        let framed = format!("«{}»", &login[..30]);
        assert_eq!(bundle.scrub(&framed), format!("«{SCRUBBED}»"));
    }

    #[test]
    fn detection_reports_the_accounts_that_would_need_a_login_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        let codex_dir = tmp.path().join("codex-seat");
        write(&codex_dir, "auth.json", CODEX_LOGIN);
        let empty_dir = tmp.path().join("empty-seat");
        std::fs::create_dir_all(&empty_dir).expect("folder");
        let detect_seat = |provider, dir: &Path, token_forwarded| DetectSeat {
            account_id: format!(
                "acc-{}",
                dir.file_name().and_then(|n| n.to_str()).unwrap_or("x")
            ),
            seat: seat(provider, dir),
            token_forwarded,
        };

        // No accounts at all: each provider is judged by what a turn without an account runs as, and nothing is there.
        let none = detect_cli_logins(&[], &plain_seat, Some(&home));
        assert_eq!(none.len(), 4);
        for provider in [
            ProviderPlan::Codex,
            ProviderPlan::Claude,
            ProviderPlan::Grok,
        ] {
            assert_eq!(none[&provider].state, SandboxCliLoginState::NotFound);
            assert!(!none[&provider].available && !none[&provider].syncable);
            // why: with no account connected there is no "this account" for the reason to speak of
            let reason = &none[&provider].reason;
            assert!(reason.starts_with("No `"), "{reason}");
            assert!(!reason.contains("account"), "{reason}");
            assert!(none[&provider].fix.starts_with("Sign in to "));
        }
        assert_eq!(
            none[&ProviderPlan::Gemini].state,
            SandboxCliLoginState::LocalDaemonOnly
        );
        // why: Helmroom takes no Gemini key, so the way out is this machine or an image that is signed in
        assert!(none[&ProviderPlan::Gemini].fix.contains("VM image"));
        assert!(none.values().all(|status| status.accounts.is_empty()));

        // A program that picks the folder for itself is said to, in words that fit a provider nobody is connected to.
        let switcher = |provider| program_seat(provider, PathBuf::from("seat-switcher"));
        let undecided = detect_cli_logins(&[], &switcher, Some(&home));
        let codex = &undecided[&ProviderPlan::Codex];
        assert_eq!(codex.state, SandboxCliLoginState::Unresolved);
        assert!(!codex.available && !codex.syncable);
        assert!(codex.reason.contains("seat-switcher"), "{}", codex.reason);
        assert!(
            codex.fix.starts_with("Connect a Codex account"),
            "{}",
            codex.fix
        );
        // Antigravity has no login file whatever folder its launcher picks, so for Gemini such a program changes nothing.
        let gemini = &undecided[&ProviderPlan::Gemini];
        assert_eq!(gemini.state, SandboxCliLoginState::LocalDaemonOnly);
        assert!(gemini.fix.contains("VM image"), "{}", gemini.fix);

        // A login in the default folder counts for a provider that has no account.
        write(&home.join(".grok"), "auth.json", GROK_LOGIN);
        let seats = [
            detect_seat(ProviderPlan::Codex, &empty_dir, false),
            detect_seat(ProviderPlan::Codex, &codex_dir, false),
            detect_seat(ProviderPlan::Claude, &empty_dir, true),
        ];
        let found = detect_cli_logins(&seats, &plain_seat, Some(&home));
        // One account whose login can be copied is enough for the provider, and each account is still reported for itself.
        assert_eq!(
            found[&ProviderPlan::Codex].state,
            SandboxCliLoginState::Syncable
        );
        assert!(found[&ProviderPlan::Codex].syncable);
        assert!(found[&ProviderPlan::Codex].reason.is_empty());
        let per_account: Vec<(&str, SandboxCliLoginState, bool, bool)> = found
            [&ProviderPlan::Codex]
            .accounts
            .iter()
            .map(|account| {
                (
                    account.account_id.as_str(),
                    account.state,
                    account.reason.is_empty(),
                    account.fix.is_empty(),
                )
            })
            .collect();
        // An account that cannot be copied says why and what to do; one that can says neither.
        assert_eq!(
            per_account,
            vec![
                (
                    "acc-empty-seat",
                    SandboxCliLoginState::NotFound,
                    false,
                    false
                ),
                ("acc-codex-seat", SandboxCliLoginState::Syncable, true, true),
            ]
        );
        // Accounts that pass a token need no file, and the default folder is not looked at for them.
        assert_eq!(
            found[&ProviderPlan::Claude].state,
            SandboxCliLoginState::TokenForwarded
        );
        assert!(!found[&ProviderPlan::Claude].syncable);
        assert!(found[&ProviderPlan::Claude].reason.contains("token"));
        assert_eq!(
            found[&ProviderPlan::Claude].accounts,
            vec![SandboxCliLoginAccount {
                account_id: "acc-empty-seat".to_string(),
                state: SandboxCliLoginState::TokenForwarded,
                reason: String::new(),
                fix: String::new(),
            }]
        );
        assert_eq!(
            found[&ProviderPlan::Grok].state,
            SandboxCliLoginState::Syncable
        );
        assert!(found[&ProviderPlan::Grok].accounts.is_empty());

        // A token account does not hide another account of the same provider that needs a file.
        let mixed = [
            detect_seat(ProviderPlan::Claude, &empty_dir, true),
            detect_seat(ProviderPlan::Claude, &empty_dir, false),
        ];
        let mixed = detect_cli_logins(&mixed, &plain_seat, Some(&home));
        assert_eq!(
            mixed[&ProviderPlan::Claude].state,
            SandboxCliLoginState::NotFound
        );
        assert_eq!(
            mixed[&ProviderPlan::Claude]
                .accounts
                .iter()
                .map(|account| account.state)
                .collect::<Vec<_>>(),
            vec![
                SandboxCliLoginState::TokenForwarded,
                SandboxCliLoginState::NotFound
            ]
        );
        let serialized = serde_json::to_string(&found).expect("json");
        assert!(!serialized.contains("synthetic"), "{serialized}");
        assert!(
            !serialized.contains(&home.display().to_string()),
            "{serialized}"
        );
    }
}
