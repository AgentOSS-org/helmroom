//! Driver for E2B cloud sandboxes: the control API at `api.e2b.app` and the `envd` agent inside each sandbox.
// why: E2B splits its API in two; lifecycle calls go to the control API with the API key, while commands and files go to the sandbox's own `envd` address with an access token the control API hands out

use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;

use base64::Engine as _;
use helmroom_core::sandbox::{
    SandboxKind, SandboxState, validate_guest_path, validate_sandbox_endpoint_url,
    validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use parking_lot::Mutex;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use super::http_util::{self, REQUEST_TIMEOUT, SLOW_REQUEST_TIMEOUT};
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecEvent, ExecOutcome, ExecSink,
    ExecSpec, ExposedPort, ProbeReport, SandboxDriver, SnapshotInfo, VmInfo, is_env_name, sh_join,
};

/// The port `envd` listens on inside every sandbox.
const ENVD_PORT: u16 = 49_983;
const DEFAULT_DOMAIN: &str = "e2b.app";
const DEFAULT_TEMPLATE: &str = "base";
const DEFAULT_GUEST_USER: &str = "user";
/// How long a sandbox lives when the profile sets neither an idle pause nor a lifetime. E2B's smallest plan allows one hour.
const DEFAULT_LIFETIME_SECS: u64 = 3_600;
const MAX_CACHED_ACCESS: usize = 512;
const FLAG_COMPRESSED: u8 = 0x01;
const FLAG_END_STREAM: u8 = 0x02;
const MAX_ENVELOPE_BYTES: usize = 16 * 1024 * 1024;
const EXEC_WHAT: &str = "Running a command in the E2B sandbox";

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn provider_changed(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "The provider API may have changed. Update Helmroom, or report this.",
    )
}

// why: these calls go to the sandbox's own address and not to the E2B API, so the message names the sandbox
fn unreachable(ctx: &DriverContext, what: &str, detail: &dyn std::fmt::Display) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        ctx.redact(&format!(
            "Could not reach the E2B sandbox.\n{what} failed: {detail}"
        )),
        "Check that the sandbox is running and that the provider is up, then try again.",
    )
}

fn no_reply(ctx: &DriverContext, what: &str) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        ctx.redact(&format!(
            "The E2B sandbox did not respond in time.\n{what} failed: no reply in time"
        )),
        "The sandbox may be busy or stopped. Try again in a moment.",
    )
}

fn too_large(max_bytes: u64) -> CaptainError {
    invalid(
        format!("The file in the sandbox is larger than {max_bytes} bytes."),
        "Large files stay in the sandbox; copy them out another way.",
    )
}

/// A sandbox as create, connect and fork answer it.
#[derive(Deserialize)]
struct E2bSandbox {
    #[serde(rename = "sandboxID")]
    sandbox_id: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default, rename = "envdAccessToken")]
    envd_access_token: Option<String>,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default, rename = "cpuCount")]
    cpu_count: Option<u32>,
    #[serde(default, rename = "memoryMB")]
    memory_mb: Option<u64>,
}

/// A sandbox as `GET /sandboxes/{id}` answers it.
#[derive(Deserialize)]
struct E2bDetail {
    #[serde(default)]
    state: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    metadata: Option<HashMap<String, String>>,
    #[serde(default, rename = "envdAccessToken")]
    envd_access_token: Option<String>,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default, rename = "cpuCount")]
    cpu_count: Option<u32>,
    #[serde(default, rename = "memoryMB")]
    memory_mb: Option<u64>,
    #[serde(default, rename = "diskSizeMB")]
    disk_size_mb: Option<u64>,
}

#[derive(Deserialize)]
struct ForkResult {
    #[serde(default)]
    sandbox: Option<E2bSandbox>,
    #[serde(default)]
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct SnapshotReply {
    #[serde(rename = "snapshotID")]
    snapshot_id: String,
    #[serde(default)]
    names: Vec<String>,
}

#[derive(Default, Deserialize)]
struct StreamMessage {
    #[serde(default)]
    event: Option<ProcessEvent>,
}

#[derive(Default, Deserialize)]
struct ProcessEvent {
    #[serde(default)]
    start: Option<StartEvent>,
    #[serde(default)]
    data: Option<DataEvent>,
    #[serde(default)]
    end: Option<EndEvent>,
}

#[derive(Deserialize)]
struct StartEvent {
    #[serde(default)]
    pid: u32,
}

#[derive(Deserialize)]
struct DataEvent {
    #[serde(default)]
    stdout: Option<String>,
    #[serde(default)]
    stderr: Option<String>,
    #[serde(default)]
    pty: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct EndEvent {
    #[serde(default, rename = "exitCode", alias = "exit_code")]
    exit_code: Option<i32>,
    #[serde(default)]
    exited: bool,
    #[serde(default)]
    status: String,
}

#[derive(Default, Deserialize)]
struct StreamEnd {
    #[serde(default)]
    error: Option<ConnectError>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct ConnectError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

/// One frame of a Connect stream: a flag byte, a big-endian `u32` length, then that many bytes.
#[derive(Debug, PartialEq, Eq)]
struct Envelope {
    flags: u8,
    payload: Vec<u8>,
}

fn encode_envelope(flags: u8, payload: &[u8]) -> Result<Vec<u8>, CaptainError> {
    let length = u32::try_from(payload.len()).map_err(|_| {
        invalid(
            "The sandbox command is too long to send.",
            "Shorten the command or pass large input as a file.",
        )
    })?;
    let mut out = Vec::with_capacity(payload.len().saturating_add(5));
    out.push(flags);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Cuts a Connect stream into envelopes as the pieces arrive, however the network splits them.
#[derive(Debug, Default)]
struct EnvelopeDecoder {
    pending: Vec<u8>,
}

impl EnvelopeDecoder {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<Envelope>, CaptainError> {
        self.pending.extend_from_slice(chunk);
        let mut envelopes = Vec::new();
        let mut at = 0usize;
        while let Some(&[flags, a, b, c, d]) = self.pending.get(at..at.saturating_add(5)) {
            let length = usize::try_from(u32::from_be_bytes([a, b, c, d])).unwrap_or(usize::MAX);
            if length > MAX_ENVELOPE_BYTES {
                return Err(provider_changed(
                    "E2B sent a command stream message that is too large to read.",
                ));
            }
            let start = at.saturating_add(5);
            let Some(payload) = self.pending.get(start..start.saturating_add(length)) else {
                break;
            };
            envelopes.push(Envelope {
                flags,
                payload: payload.to_vec(),
            });
            at = start.saturating_add(length);
        }
        self.pending.drain(..at);
        Ok(envelopes)
    }
}

/// What one envelope of the process stream says.
#[derive(Debug, PartialEq, Eq)]
enum Frame {
    Started(u32),
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Ended(i32),
    /// A keepalive or an event this driver has no use for.
    Idle,
    /// The stream's last envelope, with the error `envd` ended it with, if any.
    Closed(Option<ConnectError>),
}

fn decode_output(text: &str) -> Result<Vec<u8>, CaptainError> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| provider_changed("E2B sent command output that is not valid base64."))
}

/// The exit code a finished process reports.
fn end_exit_code(end: &EndEvent) -> i32 {
    if end.exited || end.status.starts_with("exit status") {
        return end.exit_code.unwrap_or(0);
    }
    // why: a process ended by a signal has no exit code of its own; envd then reports -1 or nothing, and 137 is what a shell would show
    end.exit_code.filter(|code| *code > 0).unwrap_or(137)
}

fn read_frame(envelope: &Envelope) -> Result<Frame, CaptainError> {
    if envelope.flags & FLAG_COMPRESSED != 0 {
        return Err(provider_changed(
            "E2B sent a compressed command stream message, which was not asked for.",
        ));
    }
    if envelope.flags & FLAG_END_STREAM != 0 {
        let end: StreamEnd = serde_json::from_slice(&envelope.payload).unwrap_or_default();
        return Ok(Frame::Closed(end.error));
    }
    let message: StreamMessage = serde_json::from_slice(&envelope.payload).map_err(|_| {
        provider_changed("E2B sent a command stream message the driver cannot read.")
    })?;
    let Some(event) = message.event else {
        return Ok(Frame::Idle);
    };
    if let Some(start) = event.start {
        return Ok(Frame::Started(start.pid));
    }
    if let Some(data) = event.data {
        if let Some(text) = data.stdout.or(data.pty) {
            return decode_output(&text).map(Frame::Stdout);
        }
        if let Some(text) = data.stderr {
            return decode_output(&text).map(Frame::Stderr);
        }
        return Ok(Frame::Idle);
    }
    Ok(event
        .end
        .map_or(Frame::Idle, |end| Frame::Ended(end_exit_code(&end))))
}

/// The `Start` request for a command, as one envelope.
fn start_message(spec: &ExecSpec) -> Result<Vec<u8>, CaptainError> {
    if spec.argv.is_empty() {
        return Err(invalid(
            "A sandbox command needs a program to run.",
            "Pass at least one argument.",
        ));
    }
    let mut envs = Map::new();
    for (key, value) in &spec.env {
        if !is_env_name(key) {
            return Err(invalid(
                "A sandbox environment variable has a name a shell would not accept.",
                "Use letters, digits and underscores, not starting with a digit.",
            ));
        }
        envs.insert(key.clone(), Value::String(value.clone()));
    }
    // why: `exec` makes the reported process id the program itself instead of a shell around it, so a kill reaches the program
    let line = format!("exec {}", sh_join(&spec.argv));
    let mut process = json!({ "cmd": "/bin/bash", "args": ["-l", "-c", line], "envs": envs });
    if let Some(cwd) = spec.cwd.as_deref() {
        process["cwd"] = json!(cwd);
    }
    encode_envelope(
        0,
        json!({ "process": process, "stdin": false })
            .to_string()
            .as_bytes(),
    )
}

/// How long E2B keeps a sandbox before its one timer fires, and what the timer then does.
#[derive(Debug, PartialEq, Eq)]
struct Lifetime {
    secs: u64,
    /// The sandbox is paused, not ended, when the timer fires.
    auto_pause: bool,
    /// A running command pushes the timer back, so the timer counts idle time.
    renews: bool,
}

/// Maps a profile's idle pause and lifetime onto E2B's single timer.
fn lifetime(idle_pause_secs: Option<u64>, ttl_secs: Option<u64>) -> Lifetime {
    let bounded = |secs: u64| secs.clamp(30, 2_147_483_647);
    match (idle_pause_secs, ttl_secs) {
        (Some(idle), _) => Lifetime {
            secs: bounded(idle),
            auto_pause: true,
            renews: true,
        },
        (None, Some(ttl)) => Lifetime {
            secs: bounded(ttl),
            auto_pause: false,
            renews: false,
        },
        (None, None) => Lifetime {
            secs: DEFAULT_LIFETIME_SECS,
            auto_pause: false,
            renews: true,
        },
    }
}

/// The public address of a port of a sandbox: `https://{port}-{sandbox id}.{domain}`.
fn sandbox_url(port: u16, vm_id: &str, domain: &str) -> Result<Url, CaptainError> {
    let word = |part: &str| {
        !part.is_empty()
            && part.len() <= 63
            && !part.starts_with('-')
            && !part.ends_with('-')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !word(vm_id) {
        return Err(invalid(
            "That is not an E2B sandbox id.",
            "E2B sandbox ids hold only letters, digits and dashes.",
        ));
    }
    if domain.len() > 190 || !domain.split('.').all(word) {
        return Err(provider_changed(
            "E2B answered with a sandbox domain that is not a host name.",
        ));
    }
    // why: a host name cannot be built from URL parts, so both pieces are held to host-name characters first and the parsed host is compared afterwards
    let host = format!("{port}-{vm_id}.{domain}").to_ascii_lowercase();
    let url = validate_sandbox_endpoint_url(&format!("https://{host}"))?;
    if url.host_str() != Some(host.as_str()) {
        return Err(provider_changed(
            "E2B answered with a sandbox domain that is not a host name.",
        ));
    }
    Ok(url)
}

async fn wait_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Hands output to the reader. False when the reader is gone or the command was cancelled meanwhile.
async fn deliver(sink: &ExecSink, cancel: &CancelToken, event: ExecEvent) -> bool {
    tokio::select! {
        sent = sink.send(event) => sent.is_ok(),
        () = cancel.cancelled() => false,
    }
}

/// What reaching a sandbox's `envd` needs; the control API hands it out.
#[derive(Clone, Default)]
struct EnvdAccess {
    token: Option<String>,
    domain: Option<String>,
}

/// One sandbox's `envd`: its address, the access token and the guest user to act as.
struct EnvdLink {
    base: Url,
    token: Option<String>,
    user: String,
}

impl EnvdLink {
    /// `envd` picks the guest user from a basic-auth user name with an empty password.
    fn user_header(&self) -> String {
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{}:", self.user))
        )
    }

    /// Takes the access token out of an error before anyone reads it.
    fn scrub(&self, mut err: CaptainError) -> CaptainError {
        if let Some(token) = self.token.as_deref().filter(|token| token.len() >= 6) {
            err.message = err.message.replace(token, "[redacted]");
        }
        err
    }
}

/// Talks to the E2B control API with the profile's API key and to each sandbox's `envd` with its access token.
pub struct E2bDriver {
    http: reqwest::Client,
    /// Access tokens by profile and sandbox, so a command does not cost a control API call each time. Never stored on disk.
    access: Mutex<HashMap<String, EnvdAccess>>,
}

impl std::fmt::Debug for E2bDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // why: the cache holds access tokens, which must never reach a log
        f.debug_struct("E2bDriver").finish_non_exhaustive()
    }
}

impl Default for E2bDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl E2bDriver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            http: http_util::build_client(),
            access: Mutex::new(HashMap::new()),
        }
    }

    fn api(
        &self,
        ctx: &DriverContext,
        method: reqwest::Method,
        segments: &[&str],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        self.api_query(ctx, method, segments, &[])
    }

    fn api_query(
        &self,
        ctx: &DriverContext,
        method: reqwest::Method,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        let mut url = http_util::join(&http_util::endpoint(ctx)?, segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(self
            .http
            .request(method, url)
            .header("X-API-Key", ctx.require_secret()?))
    }

    fn envd(
        &self,
        link: &EnvdLink,
        vm_id: &str,
        method: reqwest::Method,
        segments: &[&str],
        query: &[(&str, &str)],
    ) -> Result<reqwest::RequestBuilder, CaptainError> {
        let mut url = http_util::join(&link.base, segments)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let mut request = self
            .http
            .request(method, url)
            .header("E2b-Sandbox-Id", vm_id)
            .header("E2b-Sandbox-Port", ENVD_PORT.to_string());
        if let Some(token) = link.token.as_deref() {
            request = request.header("X-Access-Token", token);
        }
        Ok(request)
    }

    fn cache_key(ctx: &DriverContext, vm_id: &str) -> String {
        format!("{}/{vm_id}", ctx.profile.id.as_str())
    }

    fn remember(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        token: Option<String>,
        domain: Option<String>,
    ) -> EnvdAccess {
        let key = Self::cache_key(ctx, vm_id);
        let mut cache = self.access.lock();
        let known = cache.remove(&key).unwrap_or_default();
        // why: not every reply repeats the token and the domain, and one that leaves them out must not erase what is known
        let access = EnvdAccess {
            token: token.filter(|token| !token.is_empty()).or(known.token),
            domain: domain.filter(|domain| !domain.is_empty()).or(known.domain),
        };
        if cache.len() >= MAX_CACHED_ACCESS {
            cache.clear();
        }
        cache.insert(key, access.clone());
        access
    }

    async fn detail(&self, ctx: &DriverContext, vm_id: &str) -> Result<E2bDetail, CaptainError> {
        let request = self.api(ctx, reqwest::Method::GET, &["sandboxes", vm_id])?;
        let mut detail: E2bDetail =
            http_util::json(ctx, "Reading the E2B sandbox", request, REQUEST_TIMEOUT).await?;
        self.remember(
            ctx,
            vm_id,
            detail.envd_access_token.take(),
            detail.domain.take(),
        );
        Ok(detail)
    }

    /// The access to a sandbox's `envd`, and whether it was just fetched.
    async fn access(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        refresh: bool,
    ) -> Result<(EnvdAccess, bool), CaptainError> {
        let key = Self::cache_key(ctx, vm_id);
        if !refresh {
            let cached = self.access.lock().get(&key).cloned();
            if let Some(access) = cached {
                return Ok((access, false));
            }
        }
        self.detail(ctx, vm_id).await?;
        let fetched = self.access.lock().get(&key).cloned().unwrap_or_default();
        Ok((fetched, true))
    }

    fn domain(ctx: &DriverContext, access: &EnvdAccess) -> String {
        if let Some(domain) = access.domain.as_deref() {
            return domain.to_string();
        }
        // why: a self-hosted E2B serves its API at `api.<domain>` and its sandboxes under `<domain>`
        http_util::endpoint(ctx)
            .ok()
            .and_then(|url| {
                url.host_str()
                    .and_then(|host| host.strip_prefix("api."))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| DEFAULT_DOMAIN.to_string())
    }

    /// The profile's settings for reaching `envd`: an address that replaces the computed one, and the guest user.
    fn envd_settings(ctx: &DriverContext) -> Result<(Option<Url>, String), CaptainError> {
        let fixed = http_util::config_url(ctx, "envd_url")?;
        let user = ctx
            .profile
            .extra_config_str("user")
            .unwrap_or_else(|| DEFAULT_GUEST_USER.to_string());
        let user_ok = user.len() <= 32
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if !user_ok {
            return Err(invalid(
                "The sandbox profile's `user` setting is not a user name.",
                "Use letters, digits, dots, dashes and underscores.",
            ));
        }
        Ok((fixed, user))
    }

    async fn link(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        refresh: bool,
    ) -> Result<(EnvdLink, bool), CaptainError> {
        // why: the settings are checked before the first request, so a bad address or user costs no call
        let (fixed, user) = Self::envd_settings(ctx)?;
        let (access, fresh) = self.access(ctx, vm_id, refresh).await?;
        let base = match fixed {
            Some(url) => url,
            None => sandbox_url(ENVD_PORT, vm_id, &Self::domain(ctx, &access))?,
        };
        Ok((
            EnvdLink {
                base,
                token: access.token,
                user,
            },
            fresh,
        ))
    }

    /// Sends a request to a sandbox's `envd` and returns the reply once it is a success.
    /// An access token `envd` refuses is fetched again once, since a resumed sandbox may have a new one.
    async fn envd_open(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        what: &str,
        timeout: Duration,
        build: &(dyn Fn(&EnvdLink) -> Result<reqwest::RequestBuilder, CaptainError> + Sync),
    ) -> Result<(reqwest::Response, EnvdLink), CaptainError> {
        let mut refresh = false;
        loop {
            let (link, fresh) = self.link(ctx, vm_id, refresh).await?;
            let response = match tokio::time::timeout(timeout, build(&link)?.send()).await {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => return Err(link.scrub(unreachable(ctx, what, &err.without_url()))),
                Err(_) => return Err(no_reply(ctx, what)),
            };
            let status = response.status();
            if status.is_success() {
                return Ok((response, link));
            }
            if matches!(status.as_u16(), 401 | 403) && !fresh && !refresh {
                refresh = true;
                continue;
            }
            let body = http_util::read_body(ctx, what, response, 64 * 1024)
                .await
                .unwrap_or_default();
            return Err(link.scrub(http_util::status_error(ctx, what, status, &body)));
        }
    }

    /// Pushes the sandbox's timer back for as long as a command runs. Never returns.
    async fn keep_timer(&self, ctx: &DriverContext, vm_id: &str) -> Infallible {
        let life = lifetime(ctx.profile.idle_pause_secs, ctx.profile.ttl_secs);
        if !life.renews {
            // why: a fixed lifetime is not pushed back, so there is nothing to do but wait for the command
            std::future::pending::<()>().await;
        }
        let every = Duration::from_secs((life.secs / 3).clamp(10, 300));
        loop {
            // why: a failed renewal is not worth ending the command for; the next one tries again
            if let Ok(request) =
                self.api(ctx, reqwest::Method::POST, &["sandboxes", vm_id, "timeout"])
            {
                let _ = http_util::send(
                    ctx,
                    "Renewing the E2B sandbox timer",
                    request.json(&json!({ "timeout": life.secs })),
                    Duration::from_secs(20),
                    64 * 1024,
                )
                .await;
            }
            tokio::time::sleep(every).await;
        }
    }

    async fn kill(&self, ctx: &DriverContext, vm_id: &str, link: &EnvdLink, pid: u32) {
        // why: stopping is best effort; a process that already ended makes envd answer an error, and that is fine
        if let Ok(request) = self.envd(
            link,
            vm_id,
            reqwest::Method::POST,
            &["process.Process", "SendSignal"],
            &[],
        ) {
            let request = request
                .header("Connect-Protocol-Version", "1")
                .header(AUTHORIZATION, link.user_header())
                .json(&json!({ "process": { "pid": pid }, "signal": "SIGNAL_SIGKILL" }));
            let _ = http_util::send(
                ctx,
                "Stopping the command in the E2B sandbox",
                request,
                Duration::from_secs(20),
                64 * 1024,
            )
            .await;
        }
    }

    /// Stops a command whose stream is still open. Without a process id yet, it reads on briefly to learn it.
    async fn stop_process(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        link: &EnvdLink,
        known_pid: Option<u32>,
        response: &mut reqwest::Response,
        decoder: &mut EnvelopeDecoder,
    ) {
        let pid = match known_pid {
            Some(pid) => Some(pid),
            None => tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let chunk = http_util::next_chunk(ctx, EXEC_WHAT, response)
                        .await
                        .ok()??;
                    for envelope in decoder.push(&chunk).ok()? {
                        if let Ok(Frame::Started(pid)) = read_frame(&envelope) {
                            return Some(pid);
                        }
                    }
                }
            })
            .await
            .ok()
            .flatten(),
        };
        if let Some(pid) = pid {
            self.kill(ctx, vm_id, link, pid).await;
        }
    }

    async fn run_process(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        spec: &ExecSpec,
        start: &[u8],
        sink: &ExecSink,
        cancel: &CancelToken,
    ) -> Result<ExecOutcome, CaptainError> {
        if cancel.is_cancelled() {
            return Ok(ExecOutcome::canceled());
        }
        let deadline = spec
            .timeout
            .map(|limit| tokio::time::Instant::now() + limit);
        let build = |link: &EnvdLink| {
            Ok(self
                .envd(
                    link,
                    vm_id,
                    reqwest::Method::POST,
                    &["process.Process", "Start"],
                    &[],
                )?
                .header(CONTENT_TYPE, "application/connect+json")
                .header("Connect-Protocol-Version", "1")
                .header("Keepalive-Ping-Interval", "50")
                .header(AUTHORIZATION, link.user_header())
                .body(start.to_vec()))
        };
        // why: the open is not raced against a cancel, because a command that started without its process id being read could never be stopped
        let (mut response, link) = self
            .envd_open(ctx, vm_id, EXEC_WHAT, REQUEST_TIMEOUT, &build)
            .await?;
        let mut decoder = EnvelopeDecoder::default();
        let mut pid = None;
        loop {
            let chunk = tokio::select! {
                chunk = http_util::next_chunk(ctx, EXEC_WHAT, &mut response) => Some(chunk),
                () = cancel.cancelled() => None,
                () = wait_until(deadline) => {
                    self.stop_process(ctx, vm_id, &link, pid, &mut response, &mut decoder).await;
                    return Ok(ExecOutcome::timed_out());
                }
            };
            let Some(chunk) = chunk else {
                self.stop_process(ctx, vm_id, &link, pid, &mut response, &mut decoder)
                    .await;
                return Ok(ExecOutcome::canceled());
            };
            let failure = match chunk {
                Ok(Some(bytes)) => match decoder.push(&bytes) {
                    Ok(envelopes) => {
                        let mut failure = None;
                        for envelope in envelopes {
                            let event = match read_frame(&envelope) {
                                Ok(Frame::Started(started)) => {
                                    pid = Some(started);
                                    continue;
                                }
                                Ok(Frame::Idle) => continue,
                                Ok(Frame::Ended(code)) => return Ok(ExecOutcome::exited(code)),
                                Ok(Frame::Stdout(bytes)) => ExecEvent::Stdout(bytes),
                                Ok(Frame::Stderr(bytes)) => ExecEvent::Stderr(bytes),
                                Ok(Frame::Closed(error)) => {
                                    failure = Some(stream_closed(ctx, error.as_ref()));
                                    break;
                                }
                                Err(err) => {
                                    failure = Some(err);
                                    break;
                                }
                            };
                            if !deliver(sink, cancel, event).await {
                                // why: nobody reads the output any more, so the command is stopped like a cancelled one
                                self.stop_process(
                                    ctx,
                                    vm_id,
                                    &link,
                                    pid,
                                    &mut response,
                                    &mut decoder,
                                )
                                .await;
                                return Ok(ExecOutcome::canceled());
                            }
                        }
                        match failure {
                            Some(failure) => failure,
                            None => continue,
                        }
                    }
                    Err(err) => err,
                },
                Ok(None) => stream_closed(ctx, None),
                Err(err) => err,
            };
            // why: envd keeps a command running when its stream breaks, so a command reported as failed is stopped first
            if let Some(pid) = pid {
                self.kill(ctx, vm_id, &link, pid).await;
            }
            return Err(link.scrub(failure));
        }
    }

    fn sandbox_info(sandbox: &E2bSandbox, name: &str) -> Result<VmInfo, CaptainError> {
        validate_sandbox_vm_ref(&sandbox.sandbox_id)
            .map_err(|_| provider_changed("E2B answered without a usable sandbox id."))?;
        let name = if name.is_empty() {
            sandbox
                .alias
                .as_deref()
                .filter(|alias| !alias.is_empty())
                .unwrap_or(&sandbox.sandbox_id)
        } else {
            name
        };
        let mut info = VmInfo::new(sandbox.sandbox_id.clone(), name, SandboxState::Running);
        info.vcpu = sandbox.cpu_count.filter(|count| *count > 0);
        info.memory_mib = sandbox.memory_mb.filter(|mb| *mb > 0);
        Ok(info)
    }

    async fn inspect_checked(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
    ) -> Result<VmInfo, CaptainError> {
        let detail = self.detail(ctx, vm_id).await?;
        let name = detail
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("name"))
            .or(detail.alias.as_ref())
            .filter(|name| !name.is_empty())
            .map_or(vm_id, String::as_str);
        let state = match detail.state.as_str() {
            "running" => SandboxState::Running,
            "paused" => SandboxState::Paused,
            _ => SandboxState::Failed,
        };
        let mut info = VmInfo::new(vm_id, name, state);
        info.vcpu = detail.cpu_count.filter(|count| *count > 0);
        info.memory_mib = detail.memory_mb.filter(|mb| *mb > 0);
        info.disk_gib = detail
            .disk_size_mb
            .filter(|mb| *mb > 0)
            .map(|mb| mb.div_ceil(1_024));
        Ok(info)
    }
}

/// The error for a command stream that ended before the command reported how it exited.
fn stream_closed(ctx: &DriverContext, error: Option<&ConnectError>) -> CaptainError {
    let Some(error) = error else {
        return CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!("{EXEC_WHAT} failed: the output stream ended before the command did."),
            "The sandbox may have been paused or ended. Check its state, then try again.",
        );
    };
    let said: String = error
        .message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect();
    let message = ctx.redact(&format!(
        "{EXEC_WHAT} failed: the sandbox answered {}: {said}",
        error.code
    ));
    // why: these come from envd inside a sandbox that exists, so "not found" is about the command or its folder, never about the sandbox
    match error.code.as_str() {
        "invalid_argument" | "not_found" | "failed_precondition" => {
            invalid(message, "Check the command and its working folder.")
        }
        _ => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            message,
            "Try again; if it keeps failing, check the provider's status.",
        ),
    }
}

impl SandboxDriver for E2bDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::E2b
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let checked = match self.api_query(
                ctx,
                reqwest::Method::GET,
                &["v2", "sandboxes"],
                &[("limit", "1")],
            ) {
                Ok(request) => {
                    http_util::ok(
                        ctx,
                        "Checking the E2B API key",
                        request,
                        Duration::from_secs(20),
                    )
                    .await
                }
                Err(err) => Err(err),
            };
            Ok(match checked {
                Ok(()) => ProbeReport::ok("E2B is reachable and accepted the API key."),
                Err(err) => ProbeReport::failed(err.message),
            })
        })
    }

    fn create<'a>(
        &'a self,
        ctx: &'a DriverContext,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let life = lifetime(spec.idle_pause_secs, spec.ttl_secs);
            let mut metadata = Map::new();
            if !spec.name.is_empty() {
                metadata.insert("name".to_string(), json!(spec.name));
            }
            for (key, value) in &spec.labels {
                metadata.insert(key.clone(), json!(value));
            }
            let template = spec
                .image
                .as_deref()
                .filter(|image| !image.is_empty())
                .unwrap_or(DEFAULT_TEMPLATE);
            let mut body = json!({
                "templateID": template,
                "timeout": life.secs,
                "autoPause": life.auto_pause,
                "allow_internet_access": !spec.network_isolated,
                "metadata": metadata,
            });
            if let Some(vcpu) = spec.vcpu {
                body["cpuCount"] = json!(vcpu);
            }
            if let Some(memory) = spec.memory_mib {
                body["memoryMB"] = json!(memory);
            }
            let request = self
                .api(ctx, reqwest::Method::POST, &["v2", "sandboxes"])?
                .json(&body);
            let mut sandbox: E2bSandbox = http_util::json(
                ctx,
                "Creating an E2B sandbox",
                request,
                SLOW_REQUEST_TIMEOUT,
            )
            .await?;
            let info = Self::sandbox_info(&sandbox, &spec.name)?;
            self.remember(
                ctx,
                &info.vm_id,
                sandbox.envd_access_token.take(),
                sandbox.domain.take(),
            );
            Ok(info)
        })
    }

    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.inspect_checked(ctx, vm_id).await
        })
    }

    fn exec_stream<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a ExecSpec,
        sink: &'a ExecSink,
        cancel: &'a CancelToken,
    ) -> DriverFuture<'a, ExecOutcome> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            if let Some(cwd) = spec.cwd.as_deref() {
                validate_guest_path(cwd)?;
            }
            // why: a command that is refused must not have touched the sandbox's timer first
            Self::envd_settings(ctx)?;
            let start = start_message(spec)?;
            tokio::select! {
                outcome = self.run_process(ctx, vm_id, spec, &start, sink, cancel) => outcome,
                never = self.keep_timer(ctx, vm_id) => match never {},
            }
        })
    }

    fn upload<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        guest_path: &'a str,
        content: &'a [u8],
    ) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let file_name = guest_path
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or("file");
            let (content_type, body) = http_util::multipart_file("file", file_name, content)?;
            let build = |link: &EnvdLink| {
                Ok(self
                    .envd(
                        link,
                        vm_id,
                        reqwest::Method::POST,
                        &["files"],
                        &[("path", guest_path), ("username", link.user.as_str())],
                    )?
                    .header(CONTENT_TYPE, content_type.as_str())
                    .body(body.clone()))
            };
            self.envd_open(
                ctx,
                vm_id,
                "Uploading a file to the E2B sandbox",
                SLOW_REQUEST_TIMEOUT,
                &build,
            )
            .await
            .map(|_| ())
        })
    }

    fn download<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        guest_path: &'a str,
        max_bytes: u64,
    ) -> DriverFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let what = "Downloading a file from the E2B sandbox";
            let build = |link: &EnvdLink| {
                self.envd(
                    link,
                    vm_id,
                    reqwest::Method::GET,
                    &["files"],
                    &[("path", guest_path), ("username", link.user.as_str())],
                )
            };
            let (mut response, link) = self
                .envd_open(ctx, vm_id, what, REQUEST_TIMEOUT, &build)
                .await?;
            if response.content_length().is_some_and(|len| len > max_bytes) {
                return Err(too_large(max_bytes));
            }
            let read = async {
                let mut body = Vec::new();
                while let Some(chunk) = http_util::next_chunk(ctx, what, &mut response).await? {
                    let total =
                        u64::try_from(body.len().saturating_add(chunk.len())).unwrap_or(u64::MAX);
                    if total > max_bytes {
                        return Err(too_large(max_bytes));
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(body)
            };
            match tokio::time::timeout(SLOW_REQUEST_TIMEOUT, read).await {
                Ok(result) => result.map_err(|err| link.scrub(err)),
                Err(_) => Err(no_reply(ctx, what)),
            }
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let what = "Deleting the E2B sandbox";
            let request = self.api(ctx, reqwest::Method::DELETE, &["sandboxes", vm_id])?;
            let reply = http_util::send(
                ctx,
                what,
                request,
                SLOW_REQUEST_TIMEOUT,
                http_util::MAX_REPLY_BYTES,
            )
            .await?;
            // why: a sandbox that is already gone is what destroy was asked to achieve
            if reply.status != reqwest::StatusCode::NOT_FOUND {
                http_util::expect_success(ctx, what, reply)?;
            }
            self.access.lock().remove(&Self::cache_key(ctx, vm_id));
            Ok(())
        })
    }

    fn pause<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let what = "Pausing the E2B sandbox";
            let request = self.api(ctx, reqwest::Method::POST, &["sandboxes", vm_id, "pause"])?;
            let reply = http_util::send(
                ctx,
                what,
                request,
                SLOW_REQUEST_TIMEOUT,
                http_util::MAX_REPLY_BYTES,
            )
            .await?;
            // why: E2B answers 409 for a sandbox that is already paused, which is the state pause was asked for; what it really is, the read below tells
            let accepted = reply.status != reqwest::StatusCode::CONFLICT;
            if accepted {
                http_util::expect_success(ctx, what, reply)?;
            }
            let mut info = self.inspect_checked(ctx, vm_id).await?;
            if accepted && info.state == SandboxState::Running {
                // why: the pause was carried out, so a listing that still says running is only behind
                info.state = SandboxState::Paused;
            }
            Ok(info)
        })
    }

    fn resume<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let life = lifetime(ctx.profile.idle_pause_secs, ctx.profile.ttl_secs);
            let request = self
                .api(
                    ctx,
                    reqwest::Method::POST,
                    &["v2", "sandboxes", vm_id, "connect"],
                )?
                .json(&json!({ "timeout": life.secs }));
            let mut sandbox: E2bSandbox = http_util::json(
                ctx,
                "Resuming the E2B sandbox",
                request,
                SLOW_REQUEST_TIMEOUT,
            )
            .await?;
            // why: a resumed sandbox can come back with a new access token
            self.remember(
                ctx,
                vm_id,
                sandbox.envd_access_token.take(),
                sandbox.domain.take(),
            );
            let mut info = Self::sandbox_info(&sandbox, "")?;
            info.vm_id = vm_id.to_string();
            Ok(info)
        })
    }

    fn fork<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let what = "Forking the E2B sandbox";
            let life = lifetime(spec.idle_pause_secs, spec.ttl_secs);
            let request = self
                .api(ctx, reqwest::Method::POST, &["sandboxes", vm_id, "fork"])?
                .json(&json!({ "timeout": life.secs, "count": 1 }));
            let results: Vec<ForkResult> =
                http_util::json(ctx, what, request, SLOW_REQUEST_TIMEOUT).await?;
            let first = results
                .into_iter()
                .next()
                .ok_or_else(|| provider_changed("E2B answered a fork without a result."))?;
            let Some(mut sandbox) = first.sandbox else {
                let said: String = first
                    .error
                    .map(|error| error.message)
                    .unwrap_or_default()
                    .chars()
                    .take(300)
                    .collect();
                return Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    ctx.redact(&format!("{what} failed: the copy did not start: {said}")),
                    "Try again; if it keeps failing, check the provider's status.",
                ));
            };
            let info = Self::sandbox_info(&sandbox, &spec.name)?;
            self.remember(
                ctx,
                &info.vm_id,
                sandbox.envd_access_token.take(),
                sandbox.domain.take(),
            );
            Ok(info)
        })
    }

    fn snapshot<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        name: &'a str,
    ) -> DriverFuture<'a, SnapshotInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let name = validate_sandbox_vm_ref(name)?;
            let request = self
                .api(
                    ctx,
                    reqwest::Method::POST,
                    &["sandboxes", vm_id, "snapshots"],
                )?
                .json(&json!({ "name": name }));
            let reply: SnapshotReply = http_util::json(
                ctx,
                "Snapshotting the E2B sandbox",
                request,
                SLOW_REQUEST_TIMEOUT,
            )
            .await?;
            Ok(SnapshotInfo {
                name: reply
                    .names
                    .into_iter()
                    .next()
                    .filter(|full| !full.is_empty())
                    .unwrap_or_else(|| name.to_string()),
                snapshot_id: reply.snapshot_id,
            })
        })
    }

    fn expose_port<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        port: u16,
        _public: bool,
    ) -> DriverFuture<'a, ExposedPort> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let (access, _) = self.access(ctx, vm_id, false).await?;
            let url = sandbox_url(port, vm_id, &Self::domain(ctx, &access))?;
            Ok(ExposedPort {
                port,
                url: url.as_str().trim_end_matches('/').to_string(),
                // why: E2B serves every port of a sandbox to anyone who has its address, so the answer says so even when a private one was asked for
                public: true,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(value: &Value) -> Vec<u8> {
        encode_envelope(0, value.to_string().as_bytes()).expect("envelope")
    }

    #[test]
    fn envelopes_are_cut_however_the_stream_is_split() {
        let mut stream = Vec::new();
        stream.extend(message(&json!({ "event": { "start": { "pid": 77 } } })));
        stream.extend(message(
            &json!({ "event": { "data": { "stdout": "aGVsbG8K" } } }),
        ));
        stream.extend(message(&json!({ "event": { "keepalive": {} } })));
        stream.extend(message(
            &json!({ "event": { "data": { "stderr": "AP8=" } } }),
        ));
        stream.extend(message(
            &json!({ "event": { "end": { "exitCode": 3, "exited": true, "status": "exit status 3" } } }),
        ));
        stream.extend(encode_envelope(FLAG_END_STREAM, b"{}").expect("end"));
        let expected = vec![
            Frame::Started(77),
            Frame::Stdout(b"hello\n".to_vec()),
            Frame::Idle,
            Frame::Stderr(vec![0x00, 0xff]),
            Frame::Ended(3),
            Frame::Closed(None),
        ];

        for piece in [1usize, 2, 3, 5, 7, 64, stream.len()] {
            let mut decoder = EnvelopeDecoder::default();
            let mut frames = Vec::new();
            for chunk in stream.chunks(piece) {
                for envelope in decoder.push(chunk).expect("push") {
                    frames.push(read_frame(&envelope).expect("frame"));
                }
            }
            assert_eq!(frames, expected, "pieces of {piece} bytes");
            assert!(decoder.pending.is_empty(), "nothing is left over");
        }
    }

    #[test]
    fn a_stream_that_breaks_the_protocol_is_refused() {
        let mut decoder = EnvelopeDecoder::default();
        // A length far above the limit must not make the driver wait for that many bytes.
        assert!(decoder.push(&[0, 0xff, 0xff, 0xff, 0xff]).is_err());

        let compressed = Envelope {
            flags: FLAG_COMPRESSED,
            payload: b"{}".to_vec(),
        };
        assert!(read_frame(&compressed).is_err());
        let garbage = Envelope {
            flags: 0,
            payload: b"not json".to_vec(),
        };
        assert!(read_frame(&garbage).is_err());
        let bad_output = Envelope {
            flags: 0,
            payload: json!({ "event": { "data": { "stdout": "***" } } })
                .to_string()
                .into_bytes(),
        };
        assert!(read_frame(&bad_output).is_err());

        let failed = Envelope {
            flags: FLAG_END_STREAM,
            payload: json!({ "error": { "code": "not_found", "message": "no such folder" } })
                .to_string()
                .into_bytes(),
        };
        assert_eq!(
            read_frame(&failed).expect("frame"),
            Frame::Closed(Some(ConnectError {
                code: "not_found".to_string(),
                message: "no such folder".to_string(),
            }))
        );
    }

    #[test]
    fn exit_codes_follow_what_envd_reports() {
        let end = |value: Value| -> EndEvent { serde_json::from_value(value).expect("end") };
        // Zero is left out of the JSON, as protobuf does for default values.
        assert_eq!(
            end_exit_code(&end(json!({ "exited": true, "status": "exit status 0" }))),
            0
        );
        assert_eq!(
            end_exit_code(&end(
                json!({ "exitCode": 42, "exited": true, "status": "exit status 42" })
            )),
            42
        );
        assert_eq!(
            end_exit_code(&end(json!({ "exit_code": 2, "status": "exit status 2" }))),
            2
        );
        assert_eq!(
            end_exit_code(&end(json!({ "exitCode": -1, "status": "signal: killed" }))),
            137
        );
        assert_eq!(
            end_exit_code(&end(json!({ "status": "signal: terminated" }))),
            137
        );
    }

    #[test]
    fn a_command_is_sent_as_arguments_with_its_values_kept_out_of_the_line() {
        let spec = ExecSpec {
            argv: vec!["claude".into(), "-p".into(), "it's; rm -rf /".into()],
            cwd: Some("/home/user/work space".into()),
            env: vec![("HELMROOM_TOKEN".into(), "hr_tok_secret".into())],
            timeout: None,
        };
        let bytes = start_message(&spec).expect("start");
        let mut decoder = EnvelopeDecoder::default();
        let envelopes = decoder.push(&bytes).expect("push");
        assert_eq!(envelopes.len(), 1);
        assert_eq!(envelopes[0].flags, 0);
        let sent: Value = serde_json::from_slice(&envelopes[0].payload).expect("json");
        assert_eq!(
            sent,
            json!({
                "process": {
                    "cmd": "/bin/bash",
                    "args": ["-l", "-c", "exec claude -p 'it'\\''s; rm -rf /'"],
                    "envs": { "HELMROOM_TOKEN": "hr_tok_secret" },
                    "cwd": "/home/user/work space",
                },
                "stdin": false,
            })
        );

        let bad_env = ExecSpec {
            env: vec![("A B".into(), "1".into())],
            ..ExecSpec::new(["true"])
        };
        assert!(start_message(&bad_env).is_err());
        assert!(start_message(&ExecSpec::default()).is_err());
    }

    #[test]
    fn the_one_timer_follows_the_idle_pause_then_the_lifetime() {
        assert_eq!(
            lifetime(Some(600), Some(86_400)),
            Lifetime {
                secs: 600,
                auto_pause: true,
                renews: true
            }
        );
        assert_eq!(
            lifetime(None, Some(7_200)),
            Lifetime {
                secs: 7_200,
                auto_pause: false,
                renews: false
            }
        );
        assert_eq!(
            lifetime(None, None),
            Lifetime {
                secs: DEFAULT_LIFETIME_SECS,
                auto_pause: false,
                renews: true
            }
        );
        assert_eq!(lifetime(Some(1), None).secs, 30);
        assert_eq!(lifetime(None, Some(u64::MAX)).secs, 2_147_483_647);
    }

    #[test]
    fn sandbox_addresses_are_only_built_from_host_name_parts() {
        assert_eq!(
            sandbox_url(49_983, "iabc123def456", "e2b.app")
                .expect("url")
                .as_str(),
            "https://49983-iabc123def456.e2b.app/"
        );
        assert_eq!(
            sandbox_url(3_000, "iAbC-1", "Sandbox.Example.DEV")
                .expect("url")
                .as_str(),
            "https://3000-iabc-1.sandbox.example.dev/"
        );
        for bad_id in ["", "a.b", "a_b", "a/b", "a@evil.test", "-a", "a b"] {
            assert!(sandbox_url(80, bad_id, "e2b.app").is_err(), "{bad_id}");
        }
        for bad_domain in [
            "",
            "evil.test/path",
            "evil.test:8443",
            "user@evil.test",
            "e2b..app",
            ".e2b.app",
            "e2b.app?x=1",
            "e2b.app#x",
            "10.0.0.1",
        ] {
            assert!(sandbox_url(80, "iabc", bad_domain).is_err(), "{bad_domain}");
        }
    }
}
