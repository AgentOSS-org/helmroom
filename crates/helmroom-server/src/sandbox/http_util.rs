//! HTTP plumbing shared by the drivers that talk to a provider API.

use std::time::Duration;

use helmroom_core::sandbox::validate_sandbox_endpoint_url;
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

fn unavailable(ctx: &DriverContext, what: &str, err: &dyn std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        ctx.redact(&format!(
            "{what} failed: the {} API could not be reached: {err}",
            ctx.profile.kind.display_name()
        )),
        "Check the endpoint URL and that the provider is up, then try again.",
    )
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
            Err(err) => return Err(unavailable(ctx, what, &err.without_url())),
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
            .map_err(|err| unavailable(ctx, what, &err.without_url()))?;
        let status = response.status();
        let body = read_body(ctx, what, response, max_bytes).await?;
        Ok(HttpReply { status, body })
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(unavailable(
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
        .map_err(|err| unavailable(ctx, what, &err.without_url()))?;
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
        .map_err(|err| unavailable(ctx, what, &err.without_url()))
}

fn excerpt(ctx: &DriverContext, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect();
    ctx.redact(flat.trim())
}

/// Turns a reply that is not a success into an error that says what the provider answered, without the credential.
#[must_use]
pub fn status_error(
    ctx: &DriverContext,
    what: &str,
    status: reqwest::StatusCode,
    body: &[u8],
) -> CaptainError {
    let provider = ctx.profile.kind.display_name();
    let said = excerpt(ctx, body);
    let said = if said.is_empty() {
        String::new()
    } else {
        format!(": {said}")
    };
    let message = format!(
        "{what} failed: {provider} answered HTTP {}{said}",
        status.as_u16()
    );
    match status.as_u16() {
        400 | 422 => invalid(
            message,
            "Check the sandbox profile's image and size settings.",
        ),
        // why: this is the provider refusing Helmroom's credential, not Helmroom refusing the caller, so it must not read as a permission error on the caller
        401 | 403 => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            message,
            "The provider rejected the credential. Store a valid one on the sandbox profile.",
        ),
        404 => CaptainError::new(
            ErrorCode::NotFound,
            message,
            "The provider no longer has the sandbox, or what was asked for inside it.",
        ),
        409 => CaptainError::new(
            ErrorCode::Conflict,
            message,
            "The VM is busy or in another state. Try again shortly.",
        ),
        429 => CaptainError::new(
            ErrorCode::RateLimited,
            message,
            "The provider is rate limiting. Try again shortly.",
        ),
        _ => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            message,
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
