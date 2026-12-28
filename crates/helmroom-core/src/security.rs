use std::net::IpAddr;

use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{CaptainError, ErrorCode};
use crate::types::{MissionId, WorkerId};

pub const DEFAULT_POW_DIFFICULTY: u8 = 16;
/// Upper bound for one chat, broadcast, mission, or scheduled message body.
pub const MAX_MESSAGE_BODY_BYTES: usize = 1_048_576;
pub const MAX_ATTACHMENT_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_CHAT_ATTACHMENTS: usize = 16;
pub const MAX_ATTACHMENT_FILENAME_LEN: usize = 120;

pub fn validate_cli_url(raw: &str) -> Result<Url, CaptainError> {
    let parsed = Url::parse(raw.trim()).map_err(|err| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Invalid URL '{raw}': {err}"),
            "Use http://127.0.0.1:7710 for local loopback or https://<host>:7710 for remote hosts.",
        )
    })?;

    let host = parsed.host_str().ok_or_else(|| {
        CaptainError::new(
            ErrorCode::InvalidInput,
            "URL is missing a host.",
            "Include a valid host such as http://127.0.0.1:7710.",
        )
    })?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Embedded credentials in URL are rejected.",
            "Pass tokens via --token-file, --token-stdin, or HELMROOM_TOKEN.",
        ));
    }

    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            if is_explicit_loopback_host(host) {
                Ok(parsed)
            } else {
                Err(CaptainError::new(
                    ErrorCode::TransportInsecure,
                    format!("Plain http:// is refused for off-loopback host '{host}'."),
                    "Use https:// for remote daemons; plain http:// is allowed only on 127.0.0.1, [::1], or localhost.",
                ))
            }
        }
        other => Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("Unsupported URL scheme '{other}'."),
            "Use http:// on loopback or https:// for remote daemons.",
        )),
    }
}

#[must_use]
pub fn is_explicit_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn validate_worktree_rel_path(
    mission_id: &MissionId,
    worker_id: &WorkerId,
) -> Result<String, CaptainError> {
    let m = mission_id.as_str();
    let w = worker_id.as_str();
    // why: an ID read from a request body skips `parse`; an empty or `.` ID names the folder above, and Windows treats backslashes and `:` drive prefixes as path separators/roots
    let unsafe_id = |id: &str| {
        id.is_empty()
            || id == "."
            || id.contains("..")
            || id.contains(['/', '\\', ':'])
            || id.chars().any(char::is_control)
    };
    if unsafe_id(m) || unsafe_id(w) {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Disallowed path component in worktree identifier.",
            "Use alphanumeric mission and worker IDs.",
        ));
    }
    Ok(format!(".helmroom/worktrees/{m}/{w}"))
}

pub fn validate_shared_rel_path(raw: &str) -> Result<String, CaptainError> {
    let trimmed = raw.trim().trim_start_matches("./");
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "Shared workspace file path must be 1..=200 characters.",
            "Pass a clean relative path such as `specs/auth-contract.md`.",
        ));
    }
    if trimmed.starts_with('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(CaptainError::new(
            ErrorCode::WorktreeEscape,
            "Absolute paths, backslashes, and null bytes are rejected in shared workspace paths.",
            "Use clean relative forward-slash paths inside the mission shared workspace.",
        ));
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(CaptainError::new(
                ErrorCode::WorktreeEscape,
                format!("Disallowed path segment '{seg}' in shared workspace path."),
                "Avoid empty segments, '.', or '..' in shared workspace paths.",
            ));
        }
        let valid = seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !valid {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("Invalid characters in shared workspace segment '{seg}'."),
                "Use letters, digits, '.', '_', or '-' in shared file names.",
            ));
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

pub fn sanitize_user_text(
    label: &str,
    raw: &str,
    max_bytes: usize,
) -> Result<String, CaptainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} cannot be empty."),
            format!("Provide a non-empty value for {label}."),
        ));
    }
    if trimmed.len() > max_bytes {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            format!("{label} exceeds {max_bytes} byte limit."),
            format!("Shorten {label} to under {max_bytes} bytes."),
        ));
    }
    for ch in trimmed.chars() {
        if matches!(
            ch,
            '\0' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        ) {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                format!("{label} contains disallowed control or bidi characters."),
                "Remove null bytes and Unicode bidirectional override characters.",
            ));
        }
    }
    Ok(trimmed.to_string())
}

pub fn sanitize_chat_body(
    raw: &str,
    has_attachments: bool,
    max_bytes: usize,
) -> Result<String, CaptainError> {
    if raw.trim().is_empty() && has_attachments {
        for ch in raw.chars() {
            if matches!(
                ch,
                '\0' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            ) {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "body contains disallowed control or bidi characters.",
                    "Remove null bytes and Unicode bidirectional override characters.",
                ));
            }
        }
        return Ok(String::new());
    }
    sanitize_user_text("body", raw, max_bytes)
}

fn fallback_attachment_filename(mime_hint: Option<&str>) -> &'static str {
    let base = mime_hint
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => "pasted-image.png",
        "image/jpeg" | "image/jpg" => "pasted-image.jpg",
        "image/webp" => "pasted-image.webp",
        "image/gif" => "pasted-image.gif",
        "image/svg+xml" => "pasted-image.svg",
        "application/pdf" => "attachment.pdf",
        "text/plain" => "attachment.txt",
        "text/csv" => "attachment.csv",
        "application/json" => "attachment.json",
        _ => "attachment.bin",
    }
}

#[must_use]
pub fn sanitize_attachment_filename(raw: &str, mime_hint: Option<&str>) -> String {
    let basename = raw
        .trim()
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("")
        .trim();

    let mut mapped = String::with_capacity(basename.len());
    for ch in basename.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            mapped.push(ch);
        } else {
            mapped.push('_');
        }
    }
    while mapped.contains("..") {
        mapped = mapped.replace("..", ".");
    }
    let cleaned = mapped.trim_start_matches('.').trim_end_matches('.');
    let has_meaningful = cleaned.bytes().any(|b| b.is_ascii_alphanumeric());
    if cleaned.is_empty() || !has_meaningful || cleaned == "." || cleaned == ".." {
        return fallback_attachment_filename(mime_hint).to_string();
    }

    if cleaned.len() <= MAX_ATTACHMENT_FILENAME_LEN {
        return cleaned.to_string();
    }

    if let Some(dot_idx) = cleaned.rfind('.') {
        let ext = &cleaned[dot_idx..];
        if ext.len() > 1 && ext.len() <= 16 && dot_idx > 0 {
            let max_stem = MAX_ATTACHMENT_FILENAME_LEN.saturating_sub(ext.len());
            if max_stem > 0 {
                let stem = cleaned[..dot_idx.min(max_stem)].trim_end_matches('.');
                if !stem.is_empty() {
                    return format!("{stem}{ext}");
                }
            }
        }
    }
    let cut = cleaned[..MAX_ATTACHMENT_FILENAME_LEN].trim_end_matches('.');
    if cut.is_empty() {
        fallback_attachment_filename(mime_hint).to_string()
    } else {
        cut.to_string()
    }
}

#[must_use]
pub fn extract_attachment_display_name(rel_path: &str) -> String {
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let bytes = base.as_bytes();
    if bytes.len() > 25
        && bytes[0..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'-'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'-'
        && bytes[16..24].iter().all(u8::is_ascii_hexdigit)
        && bytes[24] == b'-'
    {
        return base[25..].to_string();
    }
    base.to_string()
}

#[must_use]
pub fn redact_secrets(input: &str) -> String {
    let mut lines = Vec::new();
    for line in input.lines() {
        let mut out = line.to_string();
        out = redact_header_value(&out, "authorization:");
        out = redact_header_value(&out, "cookie:");
        out = redact_header_value(&out, "set-cookie:");
        out = redact_home_paths(&out);
        out = redact_emails(&out);
        // why: a token match also takes the letters that follow it, so `task-cookie:` or `x@task-y.io` would lose the header name or mail domain the passes above look for
        for prefix in [
            "hlm_tok_",
            "hlm_cap_",
            "hlm_wrk_",
            "hlm_sess_",
            "cpt_tok_",
            "cpt_cap_",
            "cpt_wrk_",
            "cpt_sess_",
            "sk-ant-",
            "sk-or-v1-",
            "sk-proj-",
            "sk-",
            "ghp_",
            "gho_",
            "github_pat_",
            "xoxb-",
            "xoxp-",
            "AIza",
        ] {
            out = redact_token_prefix(&out, prefix);
        }
        lines.push(out);
    }
    lines.join("\n")
}

fn redact_token_prefix(input: &str, prefix: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        result.push_str(&rest[..pos]);
        result.push_str("[REDACTED]");
        let after = &rest[pos + prefix.len()..];
        let skip = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'='))
            .count();
        rest = &after[skip..];
    }
    result.push_str(rest);
    result
}

fn redact_header_value(line: &str, header_lower: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if let Some(pos) = lower.find(header_lower) {
        let cut = pos + header_lower.len();
        if cut <= line.len() && line.is_char_boundary(cut) {
            return format!("{} [REDACTED]", &line[..cut]);
        }
    }
    line.to_string()
}

fn redact_home_paths(input: &str) -> String {
    let mut out = input.to_string();
    for root in ["/home/", "/Users/"] {
        let mut rebuilt = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(pos) = rest.find(root) {
            rebuilt.push_str(&rest[..pos]);
            rebuilt.push_str(root);
            rebuilt.push_str("<user>");
            let after = &rest[pos + root.len()..];
            let skip = after
                .bytes()
                .take_while(|b| !matches!(b, b'/' | b' ' | b'\t' | b'"' | b'\'' | b':' | b')'))
                .count();
            rest = &after[skip..];
        }
        rebuilt.push_str(rest);
        out = rebuilt;
    }
    out
}

fn redact_emails(input: &str) -> String {
    input
        .split(' ')
        .map(|word| {
            // why: `@pat@example.com` holds an address although its first `@` has nothing before it
            let has_address = word.match_indices('@').any(|(at, _)| {
                let right = &word[at + 1..];
                at > 0 && right.contains('.') && !right.starts_with('.')
            });
            if has_address {
                "[REDACTED_EMAIL]".to_string()
            } else {
                word.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[must_use]
pub fn has_leading_zero_bits(digest: &[u8], bits: u8) -> bool {
    let full_bytes = usize::from(bits / 8);
    let rem_bits = bits % 8;
    if digest.len() < full_bytes + usize::from(rem_bits > 0) {
        return false;
    }
    if digest.iter().take(full_bytes).any(|&b| b != 0) {
        return false;
    }
    if rem_bits == 0 {
        return true;
    }
    let mask = 0xFFu8 << (8 - rem_bits);
    (digest[full_bytes] & mask) == 0
}

#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[must_use]
pub fn verify_pow(nonce: &str, solution: &str, difficulty_bits: u8) -> bool {
    if nonce.is_empty() || solution.is_empty() || solution.len() > 64 {
        return false;
    }
    let mut hasher = Sha256::new();
    hasher.update(nonce.as_bytes());
    hasher.update(b":");
    hasher.update(solution.as_bytes());
    let digest = hasher.finalize();
    has_leading_zero_bits(&digest, difficulty_bits)
}

#[must_use]
pub fn solve_pow(nonce: &str, difficulty_bits: u8) -> Option<String> {
    for counter in 0u64..10_000_000 {
        let candidate = hex::encode(counter.to_be_bytes());
        if verify_pow(nonce, &candidate, difficulty_bits) {
            return Some(candidate);
        }
    }
    None
}
