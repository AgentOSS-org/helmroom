use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{CaptainError, ErrorCode};
use crate::security::is_explicit_loopback_host;

pub const DEFAULT_UPDATE_BASE_URL: &str = "https://get.helmroom.dev";
pub const UPDATE_SIGNER_IDENTITY: &str = "release@agentoss.org";
pub const UPDATE_SIGNER_NAMESPACE: &str = "agentoss-release";
pub const MAX_UPDATE_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_UPDATE_METADATA_BYTES: u64 = 2 * 1024 * 1024;

pub const SUPPORTED_UPDATE_TARGETS: &[&str] = &[
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

// why: embed install/install.sh at compile time so sync-signers.sh keeps the installer and self-updater pinned to identical YubiKey keys with zero drift
const EMBEDDED_INSTALL_SH: &str = include_str!("../../../install/install.sh");

const ALLOWED_SSH_KEY_TYPES: &[&str] = &[
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "ssh-ed25519",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
    "ssh-rsa",
];

const FORBIDDEN_SIGNER_PLACEHOLDERS: &[&str] = &[
    "PENDING-YUBIKEY-SYNC",
    "<PINNED_RELEASE_ED25519_PUBKEY>",
    "PLACEHOLDER",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrereleaseIdent {
    Numeric(u64),
    AlphaNumeric(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PrereleaseIdent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Numeric(n) => write!(f, "{n}"),
            Self::AlphaNumeric(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Semver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PrereleaseIdent>,
}

impl Semver {
    #[must_use]
    pub fn bare_version(&self) -> String {
        if self.prerelease.is_empty() {
            format!("{}.{}.{}", self.major, self.minor, self.patch)
        } else {
            let pre: Vec<String> = self.prerelease.iter().map(ToString::to_string).collect();
            format!(
                "{}.{}.{}-{}",
                self.major,
                self.minor,
                self.patch,
                pre.join(".")
            )
        }
    }

    #[must_use]
    pub fn canonical_tag(&self) -> String {
        format!("v{}", self.bare_version())
    }
}

impl fmt::Display for Semver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.bare_version())
    }
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        let triple =
            (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if triple != Ordering::Equal {
            return triple;
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                    let c = a.cmp(b);
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                self.prerelease.len().cmp(&other.prerelease.len())
            }
        }
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_numeric_part(raw: &str, label: &str, full: &str) -> Result<u64, CaptainError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid SemVer {label} component '{raw}' in '{full}'."),
            "Use standard SemVer format such as v1.0.0 or 1.2.3-rc.1.",
        ));
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "Leading zeros are disallowed in SemVer {label} component '{raw}' of '{full}'."
            ),
            "Use canonical numeric SemVer components without leading zeros.",
        ));
    }
    raw.parse::<u64>().map_err(|_| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("SemVer {label} component '{raw}' overflows u64 in '{full}'."),
            "Pass a valid release version string.",
        )
    })
}

pub fn parse_semver(raw: &str) -> Result<Semver, CaptainError> {
    if raw.chars().any(char::is_control) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Version string contains disallowed control characters.",
            "Pass a valid SemVer string such as v1.0.0.",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Version string cannot be empty.",
            "Pass a valid SemVer string such as v1.0.0.",
        ));
    }
    let without_v = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let (without_build, build_opt) = match without_v.split_once('+') {
        Some((left, build)) => (left, Some(build)),
        None => (without_v, None),
    };
    if let Some(build) = build_opt {
        if build.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Empty SemVer build metadata in '{raw}'."),
                "Remove trailing '+' or provide non-empty build metadata.",
            ));
        }
        for seg in build.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid SemVer build metadata segment '{seg}' in '{raw}'."),
                    "Build metadata segments must contain only [0-9A-Za-z-].",
                ));
            }
        }
    }

    let (core, pre_opt) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major_s = parts.next().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid SemVer '{raw}'."),
            "Expected major.minor.patch.",
        )
    })?;
    let minor_s = parts.next().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid SemVer '{raw}': missing minor version."),
            "Expected major.minor.patch.",
        )
    })?;
    let patch_s = parts.next().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid SemVer '{raw}': missing patch version."),
            "Expected major.minor.patch.",
        )
    })?;
    if parts.next().is_some() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid SemVer '{raw}': too many dot-separated core components."),
            "Expected exactly major.minor.patch.",
        ));
    }

    let major = parse_numeric_part(major_s, "major", raw)?;
    let minor = parse_numeric_part(minor_s, "minor", raw)?;
    let patch = parse_numeric_part(patch_s, "patch", raw)?;

    let mut prerelease = Vec::new();
    if let Some(pre) = pre_opt {
        if pre.is_empty() {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Empty SemVer prerelease section in '{raw}'."),
                "Provide non-empty prerelease identifiers such as -rc.1 or omit '-'.",
            ));
        }
        for seg in pre.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    format!("Invalid SemVer prerelease identifier '{seg}' in '{raw}'."),
                    "Prerelease identifiers must contain only [0-9A-Za-z-].",
                ));
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                let num = parse_numeric_part(seg, "prerelease", raw)?;
                prerelease.push(PrereleaseIdent::Numeric(num));
            } else {
                prerelease.push(PrereleaseIdent::AlphaNumeric(seg.to_string()));
            }
        }
    }

    Ok(Semver {
        major,
        minor,
        patch,
        prerelease,
    })
}

pub fn compare_versions(a: &str, b: &str) -> Result<Ordering, CaptainError> {
    let sa = parse_semver(a)?;
    let sb = parse_semver(b)?;
    Ok(sa.cmp(&sb))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeDecision {
    UpToDate,
    UpgradeAvailable,
}

pub fn check_upgrade_policy(current: &str, target: &str) -> Result<UpgradeDecision, CaptainError> {
    let current_sv = parse_semver(current)?;
    let target_sv = parse_semver(target)?;
    match target_sv.cmp(&current_sv) {
        Ordering::Less => Err(CaptainError::new(
            ErrorCode::Conflict,
            format!(
                "Refusing downgrade from {} to {}.",
                current_sv.canonical_tag(),
                target_sv.canonical_tag()
            ),
            "Self-update strictly refuses downgrades even when cryptographically signed.",
        )),
        Ordering::Equal => Ok(UpgradeDecision::UpToDate),
        Ordering::Greater => Ok(UpgradeDecision::UpgradeAvailable),
    }
}

#[must_use]
pub fn format_version_tag(raw: &str) -> String {
    match parse_semver(raw) {
        Ok(sv) => sv.canonical_tag(),
        Err(_) => {
            let trimmed = raw.trim();
            if trimmed.starts_with('v') {
                trimmed.to_string()
            } else {
                format!("v{trimmed}")
            }
        }
    }
}

pub fn validate_allowed_signers(content: &str) -> Result<String, CaptainError> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::Internal,
            "Pinned OpenSSH allowed_signers content is empty.",
            "Sync YubiKey release signers into install/install.sh and rebuild.",
        ));
    }
    for marker in FORBIDDEN_SIGNER_PLACEHOLDERS {
        if trimmed.contains(marker) {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("Pinned OpenSSH allowed_signers contains placeholder '{marker}'."),
                "Run sync-signers.sh to embed real YubiKey release public keys.",
            ));
        }
    }
    if trimmed.contains('<') || trimmed.contains('>') {
        return Err(CaptainError::new(
            ErrorCode::Internal,
            "Pinned OpenSSH allowed_signers contains angle-bracket placeholder tokens.",
            "Embed real OpenSSH public keys without template placeholders.",
        ));
    }

    let mut normalized_lines = Vec::new();
    for (idx, raw_line) in trimmed.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 3 {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("Malformed allowed_signers entry on line {}.", idx + 1),
                "Each allowed_signers line must contain identity, optional namespaces, key type, and public key.",
            ));
        }
        if tokens[0] != UPDATE_SIGNER_IDENTITY {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!(
                    "Unexpected signer identity '{}' on line {} (expected '{UPDATE_SIGNER_IDENTITY}').",
                    tokens[0],
                    idx + 1
                ),
                "Pin only release@agentoss.org signers for Helmroom self-update.",
            ));
        }

        let (key_type_idx, has_namespace_opt) = if tokens[1].starts_with("namespaces=") {
            let expected_opt = format!("namespaces=\"{UPDATE_SIGNER_NAMESPACE}\"");
            if tokens[1] != expected_opt
                && tokens[1] != format!("namespaces={UPDATE_SIGNER_NAMESPACE}")
            {
                return Err(CaptainError::new(
                    ErrorCode::Internal,
                    format!(
                        "Signer line {} specifies unexpected namespace option '{}'.",
                        idx + 1,
                        tokens[1]
                    ),
                    "Restrict release signers to namespaces=\"agentoss-release\".",
                ));
            }
            (2usize, true)
        } else {
            (1usize, false)
        };

        if tokens.len() <= key_type_idx + 1 {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!(
                    "Missing OpenSSH key material on allowed_signers line {}.",
                    idx + 1
                ),
                "Include both key algorithm and base64 public key blob.",
            ));
        }
        let key_type = tokens[key_type_idx];
        let key_blob = tokens[key_type_idx + 1];
        if !ALLOWED_SSH_KEY_TYPES.contains(&key_type) {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!(
                    "Unsupported OpenSSH key type '{key_type}' on line {}.",
                    idx + 1
                ),
                "Use standard ECDSA or Ed25519 OpenSSH release keys.",
            ));
        }
        let valid_blob = key_blob.len() >= 32
            && key_blob.starts_with("AAAA")
            && key_blob
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
        if !valid_blob {
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("Malformed OpenSSH public key blob on line {}.", idx + 1),
                "Verify the base64 OpenSSH public key in install/install.sh.",
            ));
        }
        if !has_namespace_opt {
            normalized_lines.push(format!(
                "{UPDATE_SIGNER_IDENTITY} namespaces=\"{UPDATE_SIGNER_NAMESPACE}\" {key_type} {key_blob}"
            ));
        } else {
            normalized_lines.push(line.to_string());
        }
    }

    if normalized_lines.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::Internal,
            "No valid release signers found in allowed_signers.",
            "Pin at least one release@agentoss.org public key in install/install.sh.",
        ));
    }

    let mut out = normalized_lines.join("\n");
    out.push('\n');
    Ok(out)
}

pub fn parse_allowed_signers_from_install_script(script: &str) -> Result<String, CaptainError> {
    let marker = "ALLOWED_SIGNERS_CONTENT='";
    let start = script
        .lines()
        .scan(0usize, |offset, line| {
            let line_start = *offset;
            *offset += line.len() + 1;
            let trimmed_start = line.trim_start();
            if let Some(after) = trimmed_start.strip_prefix(marker) {
                let prefix_len = line.len().saturating_sub(after.len());
                Some(Some(line_start + prefix_len))
            } else {
                Some(None)
            }
        })
        .flatten()
        .next()
        .ok_or_else(|| {
            CaptainError::new(
                ErrorCode::Internal,
                "Could not locate ALLOWED_SIGNERS_CONTENT='...' in install/install.sh.",
                "Restore the pinned ALLOWED_SIGNERS_CONTENT block in install/install.sh.",
            )
        })?;

    let rest = script.get(start..).ok_or_else(|| {
        CaptainError::new(
            ErrorCode::Internal,
            "Invalid ALLOWED_SIGNERS_CONTENT offset in install/install.sh.",
            "Inspect install/install.sh quoting.",
        )
    })?;
    let end = rest.find('\'').ok_or_else(|| {
        CaptainError::new(
            ErrorCode::Internal,
            "Unterminated ALLOWED_SIGNERS_CONTENT single-quoted string in install/install.sh.",
            "Close ALLOWED_SIGNERS_CONTENT='...' cleanly in install/install.sh.",
        )
    })?;

    validate_allowed_signers(&rest[..end])
}

pub fn pinned_allowed_signers() -> Result<String, CaptainError> {
    parse_allowed_signers_from_install_script(EMBEDDED_INSTALL_SH)
}

pub fn target_triple_for(os: &str, arch: &str) -> Result<&'static str, CaptainError> {
    match (os, arch) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        _ => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unsupported self-update platform {os}/{arch}."),
            "Supported targets: x86_64/aarch64 Linux, aarch64/x86_64 macOS, and x86_64 Windows.",
        )),
    }
}

pub fn current_target_triple() -> Result<&'static str, CaptainError> {
    target_triple_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn archive_name_for_target(target: &str) -> Result<String, CaptainError> {
    if !SUPPORTED_UPDATE_TARGETS.contains(&target) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unsupported release target triple '{target}'."),
            "Use one of the 5 published Helmroom release targets.",
        ));
    }
    if target.contains("windows") {
        Ok(format!("helmroom-{target}.zip"))
    } else {
        Ok(format!("helmroom-{target}.tar.gz"))
    }
}

pub fn expected_binaries_for_target(target: &str) -> Result<&'static [&'static str], CaptainError> {
    if !SUPPORTED_UPDATE_TARGETS.contains(&target) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unsupported release target triple '{target}'."),
            "Use one of the 5 published Helmroom release targets.",
        ));
    }
    if target.contains("windows") {
        Ok(&["helmroom.exe", "helmroomd.exe"])
    } else {
        Ok(&["helmroom", "helmroomd"])
    }
}

pub fn validate_update_base_url(raw: &str) -> Result<Url, CaptainError> {
    if raw.chars().any(char::is_control) {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Update base URL contains disallowed control characters.",
            "Pass a clean https:// URL or loopback http:// URL for local tests.",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Update base URL cannot be empty.",
            "Use https://get.helmroom.dev or omit the override.",
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid update base URL '{trimmed}': {err}"),
            "Use https://get.helmroom.dev (or http://127.0.0.1:<port> for local testing).",
        )
    })?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Embedded credentials in update base URL are rejected.",
            "Remove username/password from the update base URL.",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Query strings and fragments are disallowed in update base URL.",
            "Pass only scheme, host, optional port, and base path.",
        ));
    }
    let host = parsed.host_str().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            "Update base URL is missing a host.",
            "Use https://get.helmroom.dev.",
        )
    })?;
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            if is_explicit_loopback_host(host) {
                Ok(parsed)
            } else {
                Err(CaptainError::new(
                    ErrorCode::TransportInsecure,
                    format!(
                        "Plain http:// update base URL is refused for non-loopback host '{host}'."
                    ),
                    "Use https:// for remote release mirrors; plain http:// is permitted only on 127.0.0.1, [::1], or localhost.",
                ))
            }
        }
        other => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unsupported update base URL scheme '{other}'."),
            "Use https:// (or loopback http:// for local testing).",
        )),
    }
}

pub fn parse_sha256sums(contents: &str, filename: &str) -> Result<String, CaptainError> {
    if filename.trim().is_empty() || filename.contains('/') || filename.contains('\\') {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid archive filename '{filename}' for SHA256SUMS lookup."),
            "Pass a plain archive basename.",
        ));
    }
    let mut found: Option<String> = None;
    for raw_line in contents.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        let Some(ws_pos) = line.find([' ', '\t']) else {
            continue;
        };
        let digest_raw = &line[..ws_pos];
        let rest = line[ws_pos..].trim_start_matches([' ', '\t']);
        let candidate_name = rest.strip_prefix('*').unwrap_or(rest);
        if candidate_name != filename {
            continue;
        }
        if digest_raw.len() != 64 || !digest_raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Malformed SHA-256 digest for '{filename}' in SHA256SUMS."),
                "Expected exactly 64 hexadecimal characters.",
            ));
        }
        let lower = digest_raw.to_ascii_lowercase();
        if let Some(prev) = &found
            && prev != &lower
        {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Conflicting SHA256SUMS entries found for '{filename}'."),
                "Refusing ambiguous checksum manifest.",
            ));
        }
        found = Some(lower);
    }
    found.ok_or_else(|| {
        CaptainError::new(
            ErrorCode::NotFound,
            format!("Archive '{filename}' was not listed in verified SHA256SUMS."),
            "Verify that this release includes binaries for your target platform.",
        )
    })
}

pub fn validate_archive_entry_path(entry: &str) -> Result<String, CaptainError> {
    if entry.is_empty() || entry.contains('\0') || entry.chars().any(char::is_control) {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Archive entry path is empty or contains disallowed control/NUL bytes.",
            "Refusing malformed release archive.",
        ));
    }
    if entry.contains('\\') {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Archive entry '{entry}' contains disallowed backslash."),
            "Refusing release archive with non-POSIX path separators.",
        ));
    }
    if entry.starts_with('/') {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Archive entry '{entry}' uses an absolute path."),
            "Refusing release archive with absolute extraction path.",
        ));
    }
    let bytes = entry.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Archive entry '{entry}' contains a drive prefix."),
            "Refusing release archive with Windows drive prefix.",
        ));
    }

    let without_trailing = entry.trim_end_matches('/');
    if without_trailing == "." {
        return Ok(".".to_string());
    }

    let mut stripped = without_trailing;
    while let Some(rest) = stripped.strip_prefix("./") {
        stripped = rest;
    }
    if stripped.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            format!("Archive entry '{entry}' normalized to empty path."),
            "Refusing malformed release archive.",
        ));
    }

    let mut clean_parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Archive entry '{entry}' contains unsafe path segment '{seg}'."),
                "Refusing release archive with path traversal or invalid segment.",
            ));
        }
        clean_parts.push(seg);
    }
    Ok(clean_parts.join("/"))
}

pub struct StreamingSha256 {
    hasher: Sha256,
}

impl fmt::Debug for StreamingSha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingSha256").finish_non_exhaustive()
    }
}

impl Default for StreamingSha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingSha256 {
    #[must_use]
    pub fn new() -> Self {
        Self {
            hasher: Sha256::new(),
        }
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
    }

    #[must_use]
    pub fn finalize_bytes(self) -> [u8; 32] {
        let digest = self.hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    #[must_use]
    pub fn finalize_hex(self) -> String {
        hex::encode(self.finalize_bytes())
    }
}

pub fn decode_sha256_hex(hex_str: &str) -> Result<[u8; 32], CaptainError> {
    let bytes = hex::decode(hex_str.trim()).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid hex SHA-256 digest: {err}"),
            "Expected 64 hexadecimal characters.",
        )
    })?;
    if bytes.len() != 32 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!(
                "SHA-256 digest decoded to {} bytes (expected 32).",
                bytes.len()
            ),
            "Expected 64 hexadecimal characters.",
        ));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

#[must_use]
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseArtifact {
    pub name: String,
    pub path: String,
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseEntry {
    pub version: String,
    #[serde(default)]
    pub published_ts: Option<i64>,
    #[serde(default)]
    pub checksums_path: Option<String>,
    #[serde(default)]
    pub signature_path: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<ReleaseArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleasesManifest {
    #[serde(default)]
    pub schema: u32,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub download_host: String,
    pub latest: String,
    #[serde(default)]
    pub published_ts: Option<i64>,
    #[serde(default)]
    pub releases: Vec<ReleaseEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemUpdateCheckResponse {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub target_triple: String,
    pub install_dir: String,
    pub can_self_update: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cannot_self_update_reason: Option<String>,
    pub base_url: String,
    pub signed_by: String,
    pub published_ts: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplySystemUpdateRequest {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub restart: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplySystemUpdateResponse {
    pub previous_version: String,
    pub installed_version: String,
    pub restarting: bool,
    pub install_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestartDaemonResponse {
    pub version: String,
    pub restarting: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_ordering() -> Result<(), Box<dyn std::error::Error>> {
        let v1 = parse_semver("1.0.0")?;
        let v1_prefixed = parse_semver("v1.0.0")?;
        assert_eq!(v1, v1_prefixed);
        assert_eq!(v1.canonical_tag(), "v1.0.0");
        assert_eq!(v1.bare_version(), "1.0.0");

        assert_eq!(compare_versions("v1.0.0", "1.0.0")?, Ordering::Equal);
        assert_eq!(compare_versions("1.0.0", "1.0.1")?, Ordering::Less);
        assert_eq!(compare_versions("1.0.10", "1.0.2")?, Ordering::Greater);
        assert_eq!(compare_versions("1.2.0", "1.10.0")?, Ordering::Less);
        assert_eq!(compare_versions("2.0.0", "1.9.9")?, Ordering::Greater);

        assert_eq!(compare_versions("1.0.0-rc.1", "1.0.0")?, Ordering::Less);
        assert_eq!(compare_versions("1.0.0", "1.0.0-rc.1")?, Ordering::Greater);
        assert_eq!(
            compare_versions("1.0.0-rc.2", "1.0.0-rc.10")?,
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.0-alpha", "1.0.0-alpha.1")?,
            Ordering::Less
        );
        assert_eq!(compare_versions("1.0.0-1", "1.0.0-alpha")?, Ordering::Less);
        assert_eq!(
            compare_versions("1.0.0+build.1", "1.0.0+build.2")?,
            Ordering::Equal
        );

        assert!(parse_semver("").is_err());
        assert!(parse_semver("1.0").is_err());
        assert!(parse_semver("1.0.0.1").is_err());
        assert!(parse_semver("vv1.0.0").is_err());
        assert!(parse_semver("01.0.0").is_err());
        assert!(parse_semver("1.0.0-").is_err());
        assert!(parse_semver("1.0.0-rc.01").is_err());
        assert!(parse_semver("1.0.0\n").is_err());
        Ok(())
    }

    #[test]
    fn upgrade_policy_strictly_refuses_downgrades() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            check_upgrade_policy("1.0.0", "v1.0.0")?,
            UpgradeDecision::UpToDate
        );
        assert_eq!(
            check_upgrade_policy("1.0.0", "v1.0.1")?,
            UpgradeDecision::UpgradeAvailable
        );
        assert_eq!(
            check_upgrade_policy("1.0.0-rc.1", "v1.0.0")?,
            UpgradeDecision::UpgradeAvailable
        );

        let err = match check_upgrade_policy("1.0.0", "v0.9.9") {
            Ok(decision) => {
                return Err(format!("expected downgrade error, got {decision:?}").into());
            }
            Err(e) => e,
        };
        assert_eq!(err.code, ErrorCode::Conflict);
        assert!(err.message.to_ascii_lowercase().contains("downgrade"));

        assert!(check_upgrade_policy("1.0.0", "v1.0.0-rc.9").is_err());
        assert!(check_upgrade_policy("1.2.0", "v1.1.9").is_err());
        Ok(())
    }

    #[test]
    fn pinned_signers_extracted_from_install_sh_are_valid() -> Result<(), Box<dyn std::error::Error>>
    {
        let signers = pinned_allowed_signers()?;
        let lines: Vec<&str> = signers.lines().filter(|l| !l.trim().is_empty()).collect();
        assert!(
            !lines.is_empty(),
            "expected at least one pinned release signer"
        );
        for line in &lines {
            assert!(line.starts_with(UPDATE_SIGNER_IDENTITY));
            assert!(line.contains("namespaces=\"agentoss-release\""));
            assert!(!line.contains("PENDING-YUBIKEY-SYNC"));
            assert!(!line.contains("<PINNED_RELEASE_ED25519_PUBKEY>"));
        }

        assert!(
            parse_allowed_signers_from_install_script(
                "ALLOWED_SIGNERS_CONTENT='PENDING-YUBIKEY-SYNC'"
            )
            .is_err()
        );
        assert!(
            parse_allowed_signers_from_install_script(
                "ALLOWED_SIGNERS_CONTENT='release@agentoss.org namespaces=\"agentoss-release\" ssh-ed25519 <PINNED_RELEASE_ED25519_PUBKEY>'"
            )
            .is_err()
        );
        assert!(parse_allowed_signers_from_install_script("ALLOWED_SIGNERS_CONTENT=''").is_err());
        assert!(parse_allowed_signers_from_install_script("echo no signers").is_err());
        assert!(
            validate_allowed_signers(
                "attacker@evil.example namespaces=\"agentoss-release\" ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMockKeyData123456789012345678901234"
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn sha256sums_parser_validates_format_and_exact_name() -> Result<(), Box<dyn std::error::Error>>
    {
        let digest = "fb041ae89d98b9fad13148d75fc5cf0f49ea5eca9c05736f8e3ea40208b8ae37";
        let manifest = format!(
            "c2e7bfae5d9e8db5c5b214b9eef87d2e3601c9e13a55a44108264c220c4cd0bf  THIRD_PARTY_LICENSES\n\
             {digest}  helmroom-x86_64-unknown-linux-gnu.tar.gz\n\
             430ada2f55577dd89f51bedf5ee3a6dd9735f1e87e36e3e5a9e13019fd572bb9 *helmroom-x86_64-pc-windows-msvc.zip\n"
        );
        assert_eq!(
            parse_sha256sums(&manifest, "helmroom-x86_64-unknown-linux-gnu.tar.gz")?,
            digest
        );
        assert_eq!(
            parse_sha256sums(&manifest, "helmroom-x86_64-pc-windows-msvc.zip")?,
            "430ada2f55577dd89f51bedf5ee3a6dd9735f1e87e36e3e5a9e13019fd572bb9"
        );
        assert!(parse_sha256sums(&manifest, "missing.tar.gz").is_err());
        assert!(parse_sha256sums("deadbeef  helmroom.tar.gz\n", "helmroom.tar.gz").is_err());
        assert!(
            parse_sha256sums(
                "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz  helmroom.tar.gz\n",
                "helmroom.tar.gz"
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn update_base_url_validation_enforces_https_off_loopback()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            validate_update_base_url(DEFAULT_UPDATE_BASE_URL)?.as_str(),
            "https://get.helmroom.dev/"
        );
        assert!(validate_update_base_url("http://127.0.0.1:9999").is_ok());
        assert!(validate_update_base_url("http://[::1]:9999").is_ok());
        assert!(validate_update_base_url("http://localhost:8080").is_ok());

        let insecure = match validate_update_base_url("http://get.helmroom.dev") {
            Ok(u) => return Err(format!("expected insecure error, got {u}").into()),
            Err(e) => e,
        };
        assert_eq!(insecure.code, ErrorCode::TransportInsecure);

        assert!(validate_update_base_url("https://user:pass@get.helmroom.dev").is_err());
        assert!(validate_update_base_url("ftp://get.helmroom.dev").is_err());
        assert!(validate_update_base_url("file:///etc/passwd").is_err());
        assert!(validate_update_base_url("https://get.helmroom.dev\n").is_err());
        assert!(validate_update_base_url("https://get.helmroom.dev?x=1").is_err());
        Ok(())
    }

    #[test]
    fn archive_entry_path_rejects_traversal_and_unsafe_paths()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(validate_archive_entry_path("helmroom")?, "helmroom");
        assert_eq!(validate_archive_entry_path("./helmroomd")?, "helmroomd");
        assert_eq!(validate_archive_entry_path("./")?, ".");
        assert_eq!(
            validate_archive_entry_path("docs/README.md")?,
            "docs/README.md"
        );

        for bad in [
            "",
            "/etc/passwd",
            "../escape",
            "./../escape",
            "a/../b",
            "a\\b",
            "C:evil.exe",
            "C:/evil.exe",
            "helmroom\0.bin",
            "a//b",
            "a/./b",
            "bad\npath",
        ] {
            assert!(
                validate_archive_entry_path(bad).is_err(),
                "expected archive path '{bad}' to be rejected"
            );
        }
        Ok(())
    }

    #[test]
    fn target_and_archive_helpers_cover_all_five_targets() -> Result<(), Box<dyn std::error::Error>>
    {
        for &(os, arch, expected_target, expected_archive, expected_bin0) in &[
            (
                "linux",
                "x86_64",
                "x86_64-unknown-linux-gnu",
                "helmroom-x86_64-unknown-linux-gnu.tar.gz",
                "helmroom",
            ),
            (
                "linux",
                "aarch64",
                "aarch64-unknown-linux-gnu",
                "helmroom-aarch64-unknown-linux-gnu.tar.gz",
                "helmroom",
            ),
            (
                "macos",
                "aarch64",
                "aarch64-apple-darwin",
                "helmroom-aarch64-apple-darwin.tar.gz",
                "helmroom",
            ),
            (
                "macos",
                "x86_64",
                "x86_64-apple-darwin",
                "helmroom-x86_64-apple-darwin.tar.gz",
                "helmroom",
            ),
            (
                "windows",
                "x86_64",
                "x86_64-pc-windows-msvc",
                "helmroom-x86_64-pc-windows-msvc.zip",
                "helmroom.exe",
            ),
        ] {
            let triple = target_triple_for(os, arch)?;
            assert_eq!(triple, expected_target);
            assert_eq!(archive_name_for_target(triple)?, expected_archive);
            let bins = expected_binaries_for_target(triple)?;
            assert_eq!(bins[0], expected_bin0);
            assert_eq!(bins.len(), 2);
        }
        assert!(target_triple_for("freebsd", "x86_64").is_err());
        assert!(archive_name_for_target("riscv64-unknown-linux-gnu").is_err());
        Ok(())
    }
}
