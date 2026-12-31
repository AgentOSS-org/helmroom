//! HTTP plumbing shared by the drivers that talk to a provider API.

use std::time::Duration;

use helmroom_core::sandbox::{SandboxKind, validate_sandbox_endpoint_url};
use helmroom_core::{CaptainError, ErrorCode};
use serde::de::DeserializeOwned;
use url::Url;

use super::DriverContext;

/// How long one ordinary provider call may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a call that boots, copies or stops a VM may take.
pub const SLOW_REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// The largest JSON reply a driver reads.
pub const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
/// The largest single line of a streamed reply.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// A client that never follows redirects.
// why: a redirect would carry the provider credential to whatever address the reply names
#[must_use]
pub fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("helmroom-daemon/", env!("CARGO_PKG_VERSION")))
        .build()
        .unwrap_or_default()
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

/// The API address of a profile, checked again at the moment it is used.
pub fn endpoint(ctx: &DriverContext) -> Result<Url, CaptainError> {
    let raw = ctx.profile.effective_endpoint_url().ok_or_else(|| {
        invalid(
            format!(
                "Sandbox profile \"{}\" has no endpoint URL.",
                ctx.profile.name
            ),
            "Set the provider's API address on the profile.",
        )
    })?;
    validate_sandbox_endpoint_url(raw)
}

/// An address override from the profile's extra settings, held to the same rules as the endpoint.
pub fn config_url(ctx: &DriverContext, key: &str) -> Result<Option<Url>, CaptainError> {
    ctx.profile
        .extra_config_str(key)
        .filter(|raw| !raw.trim().is_empty())
        .map(|raw| validate_sandbox_endpoint_url(&raw))
        .transpose()
}

/// Appends path segments to an address, percent-encoding each one, so an id can never add a path or a query.
pub fn join(base: &Url, segments: &[&str]) -> Result<Url, CaptainError> {
    let mut url = base.clone();
    {
        let mut path = url.path_segments_mut().map_err(|()| {
            invalid(
                "The sandbox endpoint URL cannot carry a path.",
                "Use an http or https address.",
            )
        })?;
        path.pop_if_empty();
        for segment in segments {
            if segment.is_empty() || *segment == "." || *segment == ".." {
                return Err(invalid(
                    "A sandbox request path segment is empty or relative.",
                    "This is a bug in the driver; report it.",
                ));
            }
            path.push(segment);
        }
    }
    Ok(url)
}

/// A provider's reply, read whole.
#[derive(Debug)]
pub struct HttpReply {
    pub status: reqwest::StatusCode,
    pub body: Vec<u8>,
}

/// How a call to a provider failed, as far as its error message tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailure {
    /// The provider answered and refused the credential (HTTP 401 or 403).
    Credential,
    /// The provider answered that it is down or overloaded (HTTP 5xx).
    Outage,
    /// No connection could be made.
    Unreachable,
    /// A connection was asked for and nothing came back in time.
    TimedOut,
    Other,
}

/// What the provider's credential is called on its own pages.
const fn credential_noun(kind: SandboxKind) -> &'static str {
    match kind {
        SandboxKind::Boat | SandboxKind::E2b | SandboxKind::Daytona => "API key",
        SandboxKind::Boxd | SandboxKind::FlySprites | SandboxKind::Rackbay => "token",
        SandboxKind::CustomCli | SandboxKind::Local => "credential",
    }
}

/// A message of two lines: what happened in plain words, then the technical detail a bug report needs.
// why: a console shows the first line and keeps the second behind "Show details", so a status page's markup or a JSON body is never the headline
fn two_lines(ctx: &DriverContext, lead: &str, detail: &str) -> String {
    ctx.redact(&format!("{lead}\n{detail}"))
}

/// The plain-words line of a provider error message.
#[must_use]
pub fn lead_line(message: &str) -> &str {
    message.lines().next().unwrap_or("").trim()
}

/// An error and everything that caused it, on one line.
fn with_causes(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut cause = err.source();
    while let Some(inner) = cause {
        let piece = inner.to_string();
        if !piece.is_empty() && !text.contains(&piece) {
            text.push_str(": ");
            text.push_str(&piece);
        }
        cause = inner.source();
    }
    text.chars().take(300).collect()
}

/// The error for a provider that no connection could be made to.
#[must_use]
pub fn unreachable(
    ctx: &DriverContext,
    what: &str,
    detail: &dyn std::fmt::Display,
) -> CaptainError {
    let provider = ctx.profile.kind.display_name();
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        two_lines(
            ctx,
            &format!("Could not reach {provider}."),
            &format!("{what} failed: {detail}"),
        ),
        "Check the endpoint URL and that the provider is up, then try again.",
    )
}

/// The error for a provider that was asked and did not answer in time.
#[must_use]
pub fn timed_out(ctx: &DriverContext, what: &str, detail: &dyn std::fmt::Display) -> CaptainError {
    let provider = ctx.profile.kind.display_name();
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        two_lines(
            ctx,
            &format!("{provider} did not respond in time."),
            &format!("{what} failed: {detail}"),
        ),
        "The provider may be slow or down. Try again in a moment.",
    )
}

/// The error for a request that never got an answer: a timeout, or no connection at all.
fn transport_error(ctx: &DriverContext, what: &str, err: reqwest::Error) -> CaptainError {
    let err = err.without_url();
    let detail = with_causes(&err);
    if err.is_timeout() {
        timed_out(ctx, what, &detail)
    } else {
        unreachable(ctx, what, &detail)
    }
}

/// The HTTP status a provider answered with, read back from a message written by this module.
#[must_use]
pub fn http_status_of(message: &str) -> Option<u16> {
    // why: only the detail line is read, because the lead of a refused request quotes the provider's own words
    message
        .lines()
        .nth(1)
        .and_then(|detail| detail.split_once("failed: HTTP "))
        .and_then(|(_, rest)| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok())
}

/// Reads how a call failed back from a message written by this module.
#[must_use]
pub fn provider_failure(message: &str) -> ProviderFailure {
    let lead = lead_line(message);
    match http_status_of(message) {
        Some(401 | 403) => ProviderFailure::Credential,
        Some(500..=599) => ProviderFailure::Outage,
        Some(_) => ProviderFailure::Other,
        None if lead.starts_with("Could not reach ") => ProviderFailure::Unreachable,
        None if lead.ends_with(" did not respond in time.") => ProviderFailure::TimedOut,
        None => ProviderFailure::Other,
    }
}

/// Reads a reply body, refusing one larger than `max_bytes`.
pub async fn read_body(
    ctx: &DriverContext,
    what: &str,
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, CaptainError> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(CaptainError::new(
                        ErrorCode::ProviderUnavailable,
                        format!(
                            "{what} failed: the {} reply is larger than {max_bytes} bytes.",
                            ctx.profile.kind.display_name()
                        ),
                        "Ask for less at once.",
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(body),
            Err(err) => return Err(transport_error(ctx, what, err)),
        }
    }
}

/// Sends a request and reads the whole reply, whatever its status.
pub async fn send(
    ctx: &DriverContext,
    what: &str,
    request: reqwest::RequestBuilder,
    timeout: Duration,
    max_bytes: usize,
) -> Result<HttpReply, CaptainError> {
    let work = async {
        let response = request
            .send()
            .await
            .map_err(|err| transport_error(ctx, what, err))?;
        let status = response.status();
        let body = read_body(ctx, what, response, max_bytes).await?;
        Ok(HttpReply { status, body })
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(timed_out(
            ctx,
            what,
            &format!("no reply within {} seconds", timeout.as_secs()),
        )),
    }
}

/// Sends a request whose reply is read piece by piece. A reply that is not a success is turned into an error here.
pub async fn open_stream(
    ctx: &DriverContext,
    what: &str,
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, CaptainError> {
    let response = request
        .send()
        .await
        .map_err(|err| transport_error(ctx, what, err))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = read_body(ctx, what, response, 64 * 1024)
        .await
        .unwrap_or_default();
    Err(status_error(ctx, what, status, &body))
}

/// Reads the next piece of a streamed reply.
pub async fn next_chunk(
    ctx: &DriverContext,
    what: &str,
    response: &mut reqwest::Response,
) -> Result<Option<Vec<u8>>, CaptainError> {
    response
        .chunk()
        .await
        .map(|chunk| chunk.map(|bytes| bytes.to_vec()))
        .map_err(|err| transport_error(ctx, what, err))
}

/// The longest quote of a provider's own words that an error message carries.
const SUMMARY_MAX_CHARS: usize = 300;

/// The first text a JSON error body holds under one of the names providers use for it.
fn json_error_text(value: &serde_json::Value, depth: usize) -> Option<String> {
    const NAMES: [&str; 8] = [
        "error",
        "message",
        "detail",
        "error_description",
        "msg",
        "reason",
        "title",
        "errors",
    ];
    if depth > 4 {
        return None;
    }
    match value {
        serde_json::Value::String(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        serde_json::Value::Object(map) => NAMES
            .iter()
            .filter_map(|name| map.get(*name))
            .find_map(|inner| json_error_text(inner, depth + 1)),
        serde_json::Value::Array(items) => items
            .iter()
            .find_map(|inner| json_error_text(inner, depth + 1)),
        _ => None,
    }
}

/// The machine-readable code a JSON error body names, such as `quota_exceeded`.
// why: drivers tell one refusal from another by this code, and a bug report needs it, so it stays in the detail line; anything that is not a plain identifier is left out
fn json_error_code(body: &[u8]) -> Option<String> {
    const NAMES: [&str; 3] = ["code", "error_code", "errorCode"];
    let named = |map: &serde_json::Map<String, serde_json::Value>| {
        NAMES
            .iter()
            .filter_map(|name| map.get(*name).and_then(serde_json::Value::as_str))
            .map(str::trim)
            .find(|code| {
                (1..=64).contains(&code.len())
                    && code.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':')
                    })
            })
            .map(str::to_string)
    };
    let value = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    let map = value.as_object()?;
    named(map).or_else(|| {
        map.get("error")
            .and_then(serde_json::Value::as_object)
            .and_then(named)
    })
}

/// True for text that holds a tag, so a status page or an XML error is never quoted as it came.
fn has_markup(text: &str) -> bool {
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        let opens_tag = after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!' || c == '?');
        if opens_tag && after.contains('>') {
            return true;
        }
        rest = after;
    }
    false
}

/// What sits between `<name ...>` and `</name>`, whatever the case of the tag.
fn tag_text<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    let open = lower.find(&format!("<{name}"))?;
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find(&format!("</{name}"))?;
    text.get(start..end)
}

/// Markup with one kind of element taken out, its tags and what they hold.
fn without_element(markup: &str, name: &str) -> String {
    let mut text = markup.to_string();
    loop {
        // why: lower-casing ASCII keeps every byte where it was, so a position found here is the same position in `text`
        let lower = text.to_ascii_lowercase();
        let Some(open) = lower.find(&format!("<{name}")) else {
            return text;
        };
        let end = match lower[open..].find(&format!("</{name}")) {
            Some(offset) => {
                let close = open + offset;
                lower[close..]
                    .find('>')
                    .map_or(lower.len(), |gt| close + gt + 1)
            }
            None => lower.len(),
        };
        text.replace_range(open..end, " ");
    }
}

/// Markup with every tag, script and style taken out, leaving the words a reader would see.
fn visible_text(markup: &str) -> String {
    let text = without_element(&without_element(markup, "script"), "style");
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            _ => out.push(c),
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", " ")
        .replace("&gt;", " ")
        .replace("&amp;", "&")
}

/// What a provider's reply says in plain words: the error text of a JSON body, the title or the words of a
/// status page, or the text itself. It never holds markup, a raw JSON body, or the credential.
fn plain_summary(ctx: &DriverContext, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    let said = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        // why: a JSON body with no error text in it says nothing a person can read, so nothing is quoted
        serde_json::from_str::<serde_json::Value>(trimmed)
            .ok()
            .and_then(|value| json_error_text(&value, 0))
            .unwrap_or_default()
    } else if has_markup(trimmed) {
        match tag_text(trimmed, "title").map(visible_text) {
            Some(title) if !title.trim().is_empty() => title,
            _ => visible_text(trimmed),
        }
    } else {
        trimmed.to_string()
    };
    let said = if has_markup(&said) {
        visible_text(&said)
    } else {
        said
    };
    let flat = said
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    // why: the credential is taken out before the text is cut, so a cut can never leave half of it behind
    ctx.redact(&flat).chars().take(SUMMARY_MAX_CHARS).collect()
}

/// Turns a reply that is not a success into an error that says what happened in plain words, without the credential.
///
/// The message has two lines. The first is for a person: who refused, and whether trying again can help. The
/// second is the technical detail: the call that failed, the HTTP status, and the provider's own words as plain text.
#[must_use]
pub fn status_error(
    ctx: &DriverContext,
    what: &str,
    status: reqwest::StatusCode,
    body: &[u8],
) -> CaptainError {
    let provider = ctx.profile.kind.display_name();
    let noun = credential_noun(ctx.profile.kind);
    let code = status.as_u16();
    let reason = status.canonical_reason().unwrap_or("");
    let said = plain_summary(ctx, body);
    // why: a status page titled "502 Bad Gateway" only repeats the status line
    let repeats_status =
        said.eq_ignore_ascii_case(reason) || said.eq_ignore_ascii_case(&format!("{code} {reason}"));
    let mut detail = format!("{what} failed: HTTP {code}");
    if !reason.is_empty() {
        detail.push(' ');
        detail.push_str(reason);
    }
    if !said.is_empty() && !repeats_status {
        detail.push_str(": ");
        detail.push_str(&said);
    }
    if let Some(named) = json_error_code(body) {
        detail.push_str(" (code ");
        detail.push_str(&ctx.redact(&named));
        detail.push(')');
    }
    // why: a refused request is explained by what the provider said about it, so those words are part of the lead
    let quoting = |lead: String| {
        if said.is_empty() || repeats_status {
            format!("{lead}.")
        } else {
            format!("{lead}: {said}")
        }
    };
    match code {
        400 | 422 => invalid(
            two_lines(
                ctx,
                &quoting(format!(
                    "{provider} did not accept the request (HTTP {code})"
                )),
                &detail,
            ),
            "Check the sandbox profile's image and size settings.",
        ),
        // why: this is the provider refusing Helmroom's credential, not Helmroom refusing the caller, so it must not read as a permission error on the caller
        401 => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            two_lines(ctx, &format!("{provider} rejected this {noun}."), &detail),
            format!("Check the {noun}, or create a new one, and store it on the sandbox profile."),
        ),
        403 => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            two_lines(
                ctx,
                &format!(
                    "{provider} denied access for this account or {}.",
                    noun.trim_start_matches("API ")
                ),
                &detail,
            ),
            format!(
                "Check that the account behind this {noun} may use sandboxes, or store another {noun} on the sandbox profile."
            ),
        ),
        404 => CaptainError::new(
            ErrorCode::NotFound,
            two_lines(
                ctx,
                &quoting(format!(
                    "{provider} could not find what was asked for (HTTP 404)"
                )),
                &detail,
            ),
            "The provider no longer has the sandbox, or what was asked for inside it.",
        ),
        409 => CaptainError::new(
            ErrorCode::Conflict,
            two_lines(
                ctx,
                &quoting(format!("{provider} cannot do this right now (HTTP 409)")),
                &detail,
            ),
            "The VM is busy or in another state. Try again shortly.",
        ),
        429 => CaptainError::new(
            ErrorCode::RateLimited,
            two_lines(
                ctx,
                &format!("{provider} is rate limiting requests (HTTP 429). Try again in a moment."),
                &detail,
            ),
            "The provider is rate limiting. Try again shortly.",
        ),
        // why: an outage is not the user's key, so nothing here may send them off to make a new one
        500..=599 => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            two_lines(
                ctx,
                &format!(
                    "{provider} is temporarily unavailable (HTTP {code}). Try again in a moment."
                ),
                &detail,
            ),
            "If it keeps failing, check the provider's status page.",
        ),
        _ => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            two_lines(ctx, &format!("{provider} answered HTTP {code}."), &detail),
            "Try again; if it keeps failing, check the provider's status.",
        ),
    }
}

/// Fails unless the reply is a success.
pub fn expect_success(
    ctx: &DriverContext,
    what: &str,
    reply: HttpReply,
) -> Result<HttpReply, CaptainError> {
    if reply.status.is_success() {
        Ok(reply)
    } else {
        Err(status_error(ctx, what, reply.status, &reply.body))
    }
}

/// Reads a JSON reply body.
pub fn parse_json<T: DeserializeOwned>(
    ctx: &DriverContext,
    what: &str,
    body: &[u8],
) -> Result<T, CaptainError> {
    serde_json::from_slice(body).map_err(|err| {
        CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!(
                "{what} failed: the {} reply was not what the driver expects ({err}).",
                ctx.profile.kind.display_name()
            ),
            "The provider API may have changed. Update Helmroom, or report this.",
        )
    })
}

/// Sends a request and reads a successful JSON reply.
pub async fn json<T: DeserializeOwned>(
    ctx: &DriverContext,
    what: &str,
    request: reqwest::RequestBuilder,
    timeout: Duration,
) -> Result<T, CaptainError> {
    let reply = send(ctx, what, request, timeout, MAX_REPLY_BYTES).await?;
    let reply = expect_success(ctx, what, reply)?;
    parse_json(ctx, what, &reply.body)
}

/// Sends a request and checks that it succeeded, ignoring the reply body.
pub async fn ok(
    ctx: &DriverContext,
    what: &str,
    request: reqwest::RequestBuilder,
    timeout: Duration,
) -> Result<(), CaptainError> {
    let reply = send(ctx, what, request, timeout, MAX_REPLY_BYTES).await?;
    expect_success(ctx, what, reply).map(|_| ())
}

/// Cuts a byte stream into lines as the pieces arrive.
#[derive(Debug, Default)]
pub struct LineBuffer {
    pending: Vec<u8>,
}

impl LineBuffer {
    /// Adds a piece and returns every line it completed, without the line ends.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, CaptainError> {
        self.pending.extend_from_slice(chunk);
        let mut lines = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            lines.push(line);
        }
        if self.pending.len() > MAX_LINE_BYTES {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                "A sandbox provider sent a line that is too long to read.",
                "The provider API may have changed. Update Helmroom, or report this.",
            ));
        }
        Ok(lines)
    }

    /// The text after the last line end, if any.
    #[must_use]
    pub fn finish(self) -> Option<Vec<u8>> {
        (!self.pending.is_empty()).then_some(self.pending)
    }
}

/// Builds a `multipart/form-data` body holding one file. Returns the content type and the body.
pub fn multipart_file(
    field: &str,
    file_name: &str,
    content: &[u8],
) -> Result<(String, Vec<u8>), CaptainError> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    let boundary = format!("helmroom-{}", hex::encode(nonce));
    let clean = |raw: &str| -> String {
        raw.chars()
            .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
            .collect()
    };
    let mut body = Vec::with_capacity(content.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
            clean(field),
            clean(file_name)
        )
        .as_bytes(),
    );
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "boat_sk_supersecret";
    const NGINX_502: &str = "<html>\r\n<head><title>502 Bad Gateway</title></head>\r\n<body>\r\n<center><h1>502 Bad Gateway</h1></center>\r\n<hr><center>nginx</center>\r\n</body>\r\n</html>\r\n";

    fn ctx(kind: &str) -> DriverContext {
        let profile = serde_json::from_value(serde_json::json!({
            "id": "sbx-0123456789abcdef0123456789abcdef",
            "workspace_id": "default",
            "name": "Sandbox",
            "kind": kind,
            "has_secret": true,
            "endpoint_url": "",
            "auth_env_var": "",
            "cli_command": "",
            "default_image": "",
            "default_vcpu": null,
            "default_memory_mib": null,
            "default_disk_gib": null,
            "idle_pause_secs": null,
            "ttl_secs": null,
            "topology": "shared_captain",
            "network_isolated": false,
            "callback_url": "",
            "extra_config_json": "",
            "enabled": true,
            "is_default": false,
            "capabilities": helmroom_core::sandbox::SandboxCapabilities::default(),
            "last_probe_ok": null,
            "last_probe_detail": "",
            "last_probed_at": null,
            "created_at": 1,
            "updated_at": 1
        }))
        .expect("profile fixture");
        DriverContext::new(profile, Some(KEY.into()))
    }

    fn status(code: u16) -> reqwest::StatusCode {
        reqwest::StatusCode::from_u16(code).expect("status")
    }

    /// The first line of an error must be words: no tag, no JSON body, no credential.
    fn assert_plain(err: &CaptainError) {
        let lead = lead_line(&err.message);
        assert!(
            !lead.contains('<') && !lead.contains('{') && !lead.contains('}'),
            "the lead holds a wire format: {lead}"
        );
        assert!(!err.message.contains(KEY) && !err.hint.contains(KEY));
        assert!(!err.message.to_ascii_lowercase().contains("<html"));
        assert_eq!(err.message.lines().count(), 2, "{}", err.message);
    }

    #[test]
    fn a_rejected_key_is_said_in_plain_words_and_keeps_the_status_for_the_details() {
        let ctx = ctx("boat");
        let err = status_error(
            &ctx,
            "Checking the boat API key",
            status(401),
            br#"{"error":"invalid api key"}"#,
        );
        assert_eq!(
            err.message,
            "boat rejected this API key.\nChecking the boat API key failed: HTTP 401 Unauthorized: invalid api key"
        );
        assert_eq!(err.code, ErrorCode::ProviderUnavailable);
        assert!(err.hint.starts_with("Check the API key"));
        assert_plain(&err);
        assert_eq!(http_status_of(&err.message), Some(401));
        assert_eq!(provider_failure(&err.message), ProviderFailure::Credential);

        let denied = status_error(&ctx, "Creating a boat sandbox", status(403), b"");
        assert_eq!(
            denied.message,
            "boat denied access for this account or key.\nCreating a boat sandbox failed: HTTP 403 Forbidden"
        );
        assert_eq!(
            provider_failure(&denied.message),
            ProviderFailure::Credential
        );

        let token = status_error(&self::ctx("boxd"), "Checking boxd", status(401), b"");
        assert_eq!(lead_line(&token.message), "boxd rejected this token.");
    }

    #[test]
    fn an_outage_never_shows_its_status_page_or_blames_the_key() {
        let ctx = ctx("boat");
        for code in [500, 502, 503, 504] {
            let err = status_error(
                &ctx,
                "Creating a boat sandbox",
                status(code),
                NGINX_502.as_bytes(),
            );
            assert_eq!(
                lead_line(&err.message),
                format!("boat is temporarily unavailable (HTTP {code}). Try again in a moment.")
            );
            assert_plain(&err);
            assert!(!err.hint.contains("api-key") && !err.hint.contains("API key"));
            assert_eq!(provider_failure(&err.message), ProviderFailure::Outage);
            assert_eq!(http_status_of(&err.message), Some(code));
        }
        let bad_gateway = status_error(
            &ctx,
            "Creating a boat sandbox",
            status(502),
            NGINX_502.as_bytes(),
        );
        assert_eq!(
            bad_gateway.message,
            "boat is temporarily unavailable (HTTP 502). Try again in a moment.\nCreating a boat sandbox failed: HTTP 502 Bad Gateway",
            "a page that only repeats the status adds nothing to the details"
        );
    }

    #[test]
    fn a_status_page_is_reduced_to_the_words_a_reader_would_see() {
        let ctx = ctx("e2b");
        let page = "<!DOCTYPE html><html><head><style>body{color:red}</style><TITLE>Down for\nmaintenance</TITLE></head><body><script>alert('<b>')</script><h1>Back &amp; soon</h1></body></html>";
        let err = status_error(
            &ctx,
            "Creating an E2B sandbox",
            status(503),
            page.as_bytes(),
        );
        assert_eq!(
            err.message.lines().nth(1),
            Some(
                "Creating an E2B sandbox failed: HTTP 503 Service Unavailable: Down for maintenance"
            )
        );
        assert_plain(&err);

        let untitled = "<html><body><style>p{margin:0}</style><p>Gateway &lt;edge-7&gt; is <b>restarting</b></p><script>var a = '</p>';</script></body></html>";
        let err = status_error(
            &ctx,
            "Creating an E2B sandbox",
            status(500),
            untitled.as_bytes(),
        );
        let detail = err.message.lines().nth(1).unwrap_or("");
        assert_eq!(
            detail,
            "Creating an E2B sandbox failed: HTTP 500 Internal Server Error: Gateway edge-7 is restarting"
        );
        assert!(!detail.contains('<') && !detail.contains("margin") && !detail.contains("var a"));
    }

    #[test]
    fn a_json_body_gives_its_error_text_and_never_itself() {
        let ctx = ctx("rackbay");
        let said = |body: &str| plain_summary(&ctx, body.as_bytes());
        assert_eq!(said(r#"{"error":"invalid api key"}"#), "invalid api key");
        assert_eq!(
            said(
                r#"{"ok":false,"error":{"code":"quota","message":"quota exceeded"},"requestId":"req_1"}"#
            ),
            "quota exceeded"
        );
        assert_eq!(
            said(r#"{"errors":[{"detail":"image not found"}]}"#),
            "image not found"
        );
        assert_eq!(said(r#"{"status":502,"ok":false}"#), "", "nothing to read");
        assert_eq!(said(r#"{"error":"#), "", "a broken body is not quoted");
        assert_eq!(said("plain  words\n here"), "plain words here");
        assert_eq!(
            said(&format!(r#"{{"message":"key {KEY} is not valid"}}"#)),
            "key [redacted] is not valid"
        );
        assert_eq!(
            said(r#"{"message":"<html><title>Oops</title></html>"}"#),
            "Oops",
            "markup inside a JSON message is stripped too"
        );

        let refused = status_error(
            &ctx,
            "Creating a Rackbay VM",
            status(409),
            br#"{"error":"no capacity left on this rack"}"#,
        );
        assert_eq!(
            refused.message,
            "Rackbay cannot do this right now (HTTP 409): no capacity left on this rack\nCreating a Rackbay VM failed: HTTP 409 Conflict: no capacity left on this rack"
        );
        assert_eq!(refused.code, ErrorCode::Conflict);
        assert_eq!(provider_failure(&refused.message), ProviderFailure::Other);
        assert_plain(&refused);

        // why: a driver tells one refusal from another by the provider's own code, so the detail line keeps it
        for body in [
            r#"{"error":"fs/read is not available on Sprites 2","code":"unsupported_on_sprites_2"}"#,
            r#"{"error":{"code":"unsupported_on_sprites_2","message":"fs/read is not available on Sprites 2"}}"#,
        ] {
            let coded = status_error(&ctx, "Reading a file", status(409), body.as_bytes());
            assert_eq!(
                coded.message.lines().nth(1),
                Some(
                    "Reading a file failed: HTTP 409 Conflict: fs/read is not available on Sprites 2 (code unsupported_on_sprites_2)"
                )
            );
            assert!(!lead_line(&coded.message).contains("unsupported_on_sprites_2"));
            assert_plain(&coded);
        }
        let odd = status_error(
            &ctx,
            "Reading a file",
            status(409),
            br#"{"error":"busy","code":"<b>not a code</b>"}"#,
        );
        assert_eq!(
            odd.message.lines().nth(1),
            Some("Reading a file failed: HTTP 409 Conflict: busy")
        );

        let long = "x".repeat(2_000);
        let cut = status_error(&ctx, "Creating a Rackbay VM", status(400), long.as_bytes());
        assert!(cut.message.chars().count() < 800, "a long body is cut");
    }

    #[test]
    fn a_provider_that_cannot_be_reached_is_told_apart_from_one_that_is_slow() {
        let ctx = ctx("daytona");
        let refused = unreachable(
            &ctx,
            "Checking the Daytona API key",
            &format!("error sending request: connection refused ({KEY})"),
        );
        assert_eq!(
            refused.message,
            "Could not reach Daytona.\nChecking the Daytona API key failed: error sending request: connection refused ([redacted])"
        );
        assert_eq!(
            provider_failure(&refused.message),
            ProviderFailure::Unreachable
        );
        assert_eq!(http_status_of(&refused.message), None);

        let slow = timed_out(
            &ctx,
            "Checking the Daytona API key",
            &"no reply within 20 seconds",
        );
        assert_eq!(
            slow.message,
            "Daytona did not respond in time.\nChecking the Daytona API key failed: no reply within 20 seconds"
        );
        assert_eq!(provider_failure(&slow.message), ProviderFailure::TimedOut);
        assert_eq!(
            provider_failure("The profile has no credential."),
            ProviderFailure::Other
        );
        assert_eq!(
            http_status_of("A VM said: failed: HTTP 401\nnothing here"),
            None,
            "only the detail line names a status"
        );
    }

    #[test]
    fn joined_segments_cannot_add_a_path_or_a_query() {
        let base = Url::parse("https://api.example.com/v1/").expect("base");
        let url = join(&base, &["vms", "vm-1", "exec"]).expect("join");
        assert_eq!(url.as_str(), "https://api.example.com/v1/vms/vm-1/exec");
        let tricky = join(&base, &["vms", "a/b?x=1#y"]).expect("join");
        assert_eq!(
            tricky.as_str(),
            "https://api.example.com/v1/vms/a%2Fb%3Fx=1%23y"
        );
        assert!(join(&base, &["vms", ".."]).is_err());
        assert!(join(&base, &["vms", ""]).is_err());
    }

    #[test]
    fn lines_are_cut_across_pieces() {
        let mut buf = LineBuffer::default();
        assert!(buf.push(b"{\"a\":").expect("push").is_empty());
        let lines = buf.push(b"1}\r\n{\"b\":2}\npart").expect("push");
        assert_eq!(lines, vec![b"{\"a\":1}".to_vec(), b"{\"b\":2}".to_vec()]);
        assert_eq!(buf.finish(), Some(b"part".to_vec()));
    }

    #[test]
    fn a_multipart_body_wraps_the_bytes_unchanged() {
        let (content_type, body) =
            multipart_file("file", "na\"me\r\n.txt", b"\x00\x01binary").expect("multipart");
        let boundary = content_type
            .strip_prefix("multipart/form-data; boundary=")
            .expect("boundary");
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with(&format!("--{boundary}\r\n")));
        assert!(text.contains("name=\"file\"; filename=\"name.txt\""));
        assert!(text.ends_with(&format!("\r\n--{boundary}--\r\n")));
        assert!(
            body.windows(8).any(|w| w == b"\x00\x01binary"),
            "content is embedded byte for byte"
        );
    }
}
