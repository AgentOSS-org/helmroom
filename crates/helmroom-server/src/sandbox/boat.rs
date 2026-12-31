//! Driver for boat cloud sandboxes over the `boat.dev/api/v1` HTTP API.
// why: boat runs a command for at most ten minutes unless it is started detached, so every command is started in the background and its output is read by byte offset; that streams, has no time limit and can be stopped

use std::time::{Duration, Instant};

use base64::Engine as _;
use helmroom_core::sandbox::{
    SandboxKind, SandboxState, validate_guest_path, validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::http_util::{self, HttpReply, REQUEST_TIMEOUT, SLOW_REQUEST_TIMEOUT};
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecEvent, ExecOutcome, ExecSink,
    ExecSpec, ExposedPort, ProbeReport, SandboxDriver, VmInfo, is_env_name, sh_quote, shell_line,
};

/// boat refuses a sandbox delete unless this header repeats the sandbox id. The name keeps boat's old brand.
pub const BOAT_CONFIRM_DELETE_HEADER: &str = "X-Ascii-Confirm-Delete";

/// The machine sizes boat sells, smallest first, with the vCPUs and memory in MiB each one guarantees.
const MACHINE_TYPES: [(&str, u32, u64); 4] = [
    ("small", 2, 4 * 1024),
    ("default", 4, 8 * 1024),
    ("large", 8, 16 * 1024),
    ("xlarge", 16, 32 * 1024),
];
/// Codes boat documents as "the sandbox is not ready yet and the call did not run".
const NOT_READY_CODES: [&str; 3] = ["sandbox_starting", "boat_starting", "sandbox_restoring"];
/// How long a call waits for a sandbox that is still starting or restoring its disk.
const READY_WAIT: Duration = Duration::from_secs(150);
/// How long a resume waits for a stop that is still saving the disk.
const STOP_WAIT: Duration = Duration::from_secs(90);
/// boat writes at most 5 MiB per file call; larger files go in parts of this size.
const PART_BYTES: usize = 4 * 1024 * 1024;
const POLL_MIN: Duration = Duration::from_millis(300);
const POLL_MAX: Duration = Duration::from_millis(1_500);
const MAX_FAILED_POLLS: u32 = 8;
const MAX_LABELS: usize = 20;

#[derive(Debug, Deserialize)]
struct BoatSandbox {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    vcpu: Option<u32>,
    #[serde(default, rename = "memoryGB")]
    memory_gb: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct SandboxEnvelope {
    sandbox: BoatSandbox,
}

/// The answer to stop, resume and fork: the id the action applies to and, usually, the sandbox.
#[derive(Debug, Deserialize)]
struct ActionEnvelope {
    #[serde(default)]
    id: String,
    #[serde(default)]
    sandbox: Option<BoatSandbox>,
}

#[derive(Debug, Deserialize)]
struct CommandStarted {
    #[serde(rename = "processId")]
    process_id: u64,
}

#[derive(Debug, Deserialize)]
struct CommandStatus {
    #[serde(default)]
    status: String,
    #[serde(default)]
    running: bool,
    #[serde(default, rename = "exitCode")]
    exit_code: Option<i32>,
    #[serde(default)]
    signal: Option<String>,
    #[serde(default)]
    stdout: String,
    #[serde(default)]
    stderr: String,
    #[serde(default, rename = "stdoutNextOffset")]
    stdout_next_offset: Option<u64>,
    #[serde(default, rename = "stderrNextOffset")]
    stderr_next_offset: Option<u64>,
    #[serde(default)]
    more: bool,
}

#[derive(Debug, Deserialize)]
struct CommandFinished {
    #[serde(default, rename = "exitCode")]
    exit_code: Option<i32>,
    #[serde(default)]
    stderr: String,
    #[serde(default, rename = "timedOut")]
    timed_out: bool,
}

#[derive(Debug, Deserialize)]
struct FileRead {
    #[serde(default)]
    content: String,
}

#[derive(Debug, Deserialize)]
struct HostedPort {
    url: String,
    #[serde(default)]
    access: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct BoatError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    error: Option<BoatErrorBody>,
}

#[derive(Debug, Default, Deserialize)]
struct BoatErrorBody {
    #[serde(default)]
    details: Option<BoatErrorDetails>,
}

#[derive(Debug, Default, Deserialize)]
struct BoatErrorDetails {
    #[serde(default)]
    retryable: Option<bool>,
    #[serde(default, rename = "retryAfter")]
    retry_after: Option<f64>,
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn map_state(raw: &str) -> SandboxState {
    match raw {
        "init" | "provisioning" | "provisioned" | "cloning" => SandboxState::Starting,
        "ready" | "idle" | "running" => SandboxState::Running,
        // why: boat's stop saves the disk and frees the machine, which is what Helmroom calls stopped
        "archiving" | "archived" => SandboxState::Stopped,
        _ => SandboxState::Failed,
    }
}

fn vm_info(sandbox: BoatSandbox) -> VmInfo {
    VmInfo {
        state: map_state(&sandbox.state),
        preview_url: sandbox
            .url
            .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
        vcpu: sandbox.vcpu.filter(|vcpu| *vcpu > 0),
        memory_mib: sandbox
            .memory_gb
            .filter(|gb| *gb > 0)
            .map(|gb| gb.saturating_mul(1_024)),
        disk_gib: None,
        name: if sandbox.name.is_empty() {
            sandbox.id.clone()
        } else {
            sandbox.name
        },
        vm_id: sandbox.id,
    }
}

/// Picks the boat machine size for a request.
///
/// boat has no free vCPU or memory numbers, only four sizes: `small` (2 vCPU, 4 GB), `default` (4, 8),
/// `large` (8, 16) and `xlarge` (16, 32). The smallest size that covers both numbers is used; a request
/// above `xlarge` gets `xlarge`. With neither number set the field is left out and boat picks.
/// `type` in the profile's extra settings overrides all of this.
fn machine_type(
    forced: Option<&str>,
    spec: &CreateSpec,
) -> Result<Option<&'static str>, CaptainError> {
    if let Some(forced) = forced {
        return MACHINE_TYPES
            .iter()
            .find(|(name, _, _)| *name == forced)
            .map(|(name, _, _)| Some(*name))
            .ok_or_else(|| {
                invalid(
                    format!("\"{forced}\" is not a boat machine type."),
                    "Set `type` in the profile's extra settings to small, default, large or xlarge.",
                )
            });
    }
    if spec.vcpu.is_none() && spec.memory_mib.is_none() {
        return Ok(None);
    }
    let vcpu = spec.vcpu.unwrap_or(0);
    let memory = spec.memory_mib.unwrap_or(0);
    Ok(Some(
        MACHINE_TYPES
            .iter()
            .find(|(_, cores, mib)| vcpu <= *cores && memory <= *mib)
            .map_or("xlarge", |(name, _, _)| *name),
    ))
}

/// Keeps the labels boat accepts: at most 20, keys of `[A-Za-z0-9][A-Za-z0-9._/-]{0,62}`, values up to 256 bytes.
fn label_map(labels: &[(String, String)]) -> Map<String, Value> {
    let key_ok = |key: &str| {
        let mut bytes = key.bytes();
        key.len() <= 63
            && bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    };
    labels
        .iter()
        .filter(|(key, value)| key_ok(key) && value.len() <= 256)
        .take(MAX_LABELS)
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect()
}

fn ttl_value(ttl_secs: Option<u64>) -> Value {
    // why: boat stops a sandbox after one hour unless told otherwise, which would end a long turn; a profile without a lifetime means "no auto-stop"
    ttl_secs.map_or(Value::Null, |secs| json!(secs.clamp(1, 2_592_000)))
}

fn not_ready_wait(reply: &HttpReply) -> Option<Duration> {
    if reply.status.as_u16() != 409 {
        return None;
    }
    let parsed: BoatError = serde_json::from_slice(&reply.body).unwrap_or_default();
    let details = parsed.error.and_then(|body| body.details);
    let retryable = NOT_READY_CODES.contains(&parsed.code.as_str())
        || details.as_ref().and_then(|d| d.retryable) == Some(true);
    retryable.then(|| {
        let secs = details
            .and_then(|d| d.retry_after)
            .filter(|secs| secs.is_finite())
            .unwrap_or(2.0)
            .clamp(0.2, 10.0);
        Duration::from_secs_f64(secs)
    })
}

/// Refuses a sandbox whose id could not be used in a later request.
fn usable(info: VmInfo) -> Result<VmInfo, CaptainError> {
    if validate_sandbox_vm_ref(&info.vm_id).is_err() {
        return Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            "boat answered without a usable sandbox id.",
            "The provider API may have changed. Update Helmroom, or report this.",
        ));
    }
    Ok(info)
}

fn too_large(max_bytes: u64) -> CaptainError {
    invalid(
        format!("The file in the sandbox is larger than {max_bytes} bytes."),
        "Large files stay in the sandbox; copy them out another way.",
    )
}

fn unreachable(ctx: &DriverContext, what: &str, detail: &dyn std::fmt::Display) -> CaptainError {
    http_util::unreachable(ctx, what, detail)
}

fn part_dir() -> Result<String, CaptainError> {
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    Ok(format!("/tmp/.helmroom-up-{}", hex::encode(nonce)))
}

/// Hands output to the reader. False when the reader is gone or the command was cancelled meanwhile.
async fn deliver(sink: &ExecSink, cancel: &CancelToken, event: ExecEvent) -> bool {
    tokio::select! {
        sent = sink.send(event) => sent.is_ok(),
        () = cancel.cancelled() => false,
    }
}

/// What a download attempt found.
enum Fetched {
    Body(Vec<u8>),
    TooLarge,
    Refused(HttpReply),
}

/// Talks to the boat API with the profile's API key.
#[derive(Debug, Clone)]
pub struct BoatDriver {
    http: reqwest::Client,
}

impl Default for BoatDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl BoatDriver {
    #[must_use]
    pub fn new() -> Self {
        Self {
            http: http_util::build_client(),
        }
    }

    fn request(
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
            .bearer_auth(ctx.require_secret()?))
    }

    /// Sends a call that goes to the sandbox's machine, waiting out the answers that mean "not ready yet, nothing ran".
    /// Returns `None` when `cancel` fired while waiting.
    async fn machine_call(
        &self,
        ctx: &DriverContext,
        what: &str,
        build: &(dyn Fn() -> Result<reqwest::RequestBuilder, CaptainError> + Sync),
        timeout: Duration,
        cancel: Option<&CancelToken>,
    ) -> Result<Option<HttpReply>, CaptainError> {
        let begun = Instant::now();
        loop {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Ok(None);
            }
            let reply =
                http_util::send(ctx, what, build()?, timeout, http_util::MAX_REPLY_BYTES).await?;
            let Some(wait) = not_ready_wait(&reply).filter(|_| begun.elapsed() < READY_WAIT) else {
                return http_util::expect_success(ctx, what, reply).map(Some);
            };
            match cancel {
                Some(cancel) => tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = cancel.cancelled() => {}
                },
                None => tokio::time::sleep(wait).await,
            }
        }
    }

    async fn inspect_checked(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
    ) -> Result<VmInfo, CaptainError> {
        let request = self.request(ctx, reqwest::Method::GET, &["sandboxes", vm_id], &[])?;
        let reply: SandboxEnvelope =
            http_util::json(ctx, "Reading the boat sandbox", request, REQUEST_TIMEOUT).await?;
        Ok(vm_info(reply.sandbox))
    }

    async fn stop_command(&self, ctx: &DriverContext, vm_id: &str, process_id: &str) {
        // why: stopping is best effort; boat answers 404 for a command that already ended, and that is fine
        if let Ok(request) = self.request(
            ctx,
            reqwest::Method::DELETE,
            &["sandboxes", vm_id, "commands", process_id],
            &[],
        ) {
            let _ = http_util::send(
                ctx,
                "Stopping the command in the boat sandbox",
                request,
                REQUEST_TIMEOUT,
                http_util::MAX_REPLY_BYTES,
            )
            .await;
        }
    }

    async fn command_status(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        process_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<CommandStatus, CaptainError> {
        let request = self.request(
            ctx,
            reqwest::Method::GET,
            &["sandboxes", vm_id, "commands", process_id],
            &[
                ("stdoutOffset", stdout_offset.to_string().as_str()),
                ("stderrOffset", stderr_offset.to_string().as_str()),
            ],
        )?;
        http_util::json(
            ctx,
            "Reading command output from the boat sandbox",
            request,
            REQUEST_TIMEOUT,
        )
        .await
    }

    /// Runs a short script to its end and fails unless it exits with 0.
    async fn run_script(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        script: &str,
        what: &str,
    ) -> Result<(), CaptainError> {
        let body = json!({ "command": script, "timeoutSeconds": 300 });
        let build = || {
            Ok(self
                .request(
                    ctx,
                    reqwest::Method::POST,
                    &["sandboxes", vm_id, "commands"],
                    &[],
                )?
                .json(&body))
        };
        let reply = self
            .machine_call(ctx, what, &build, Duration::from_secs(330), None)
            .await?
            .ok_or_else(|| unreachable(ctx, what, &"the call was cancelled"))?;
        let finished: CommandFinished = http_util::parse_json(ctx, what, &reply.body)?;
        if finished.timed_out || finished.exit_code != Some(0) {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                ctx.redact(&format!(
                    "{what} failed inside the boat sandbox (exit code {}): {}",
                    finished.exit_code.unwrap_or(-1),
                    finished.stderr.chars().take(200).collect::<String>()
                )),
                "Check that the sandbox has free disk space.",
            ));
        }
        Ok(())
    }

    async fn write_file(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        path: &str,
        content: &[u8],
    ) -> Result<(), CaptainError> {
        let what = "Writing a file in the boat sandbox";
        let body = json!({
            "path": path,
            "content": base64::engine::general_purpose::STANDARD.encode(content),
            "encoding": "base64",
        });
        let build = || {
            Ok(self
                .request(
                    ctx,
                    reqwest::Method::PUT,
                    &["sandboxes", vm_id, "files"],
                    &[],
                )?
                .json(&body))
        };
        self.machine_call(ctx, what, &build, SLOW_REQUEST_TIMEOUT, None)
            .await
            .map(|_| ())
    }

    /// Reads a successful reply of at most `max_bytes`; any other reply comes back as it is.
    async fn fetch(
        &self,
        ctx: &DriverContext,
        what: &str,
        request: reqwest::RequestBuilder,
        max_bytes: u64,
    ) -> Result<Fetched, CaptainError> {
        let work = async {
            let mut response = request
                .send()
                .await
                .map_err(|err| unreachable(ctx, what, &err.without_url()))?;
            let status = response.status();
            if !status.is_success() {
                let body = http_util::read_body(ctx, what, response, 64 * 1024)
                    .await
                    .unwrap_or_default();
                return Ok(Fetched::Refused(HttpReply { status, body }));
            }
            let mut body = Vec::new();
            while let Some(chunk) = http_util::next_chunk(ctx, what, &mut response).await? {
                let total =
                    u64::try_from(body.len().saturating_add(chunk.len())).unwrap_or(u64::MAX);
                if total > max_bytes {
                    return Ok(Fetched::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Fetched::Body(body))
        };
        match tokio::time::timeout(SLOW_REQUEST_TIMEOUT, work).await {
            Ok(result) => result,
            Err(_) => Err(http_util::timed_out(ctx, what, &"no reply in time")),
        }
    }

    /// Reads a file through the JSON file call, which is capped at 5 MiB.
    async fn read_file_json(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        path: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, CaptainError> {
        let what = "Reading a file from the boat sandbox";
        let build = || {
            self.request(
                ctx,
                reqwest::Method::GET,
                &["sandboxes", vm_id, "files"],
                &[("path", path), ("encoding", "base64")],
            )
        };
        let reply = self
            .machine_call(ctx, what, &build, SLOW_REQUEST_TIMEOUT, None)
            .await?
            .ok_or_else(|| unreachable(ctx, what, &"the call was cancelled"))?;
        let file: FileRead = http_util::parse_json(ctx, what, &reply.body)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(file.content.trim())
            .map_err(|_| {
                CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    "boat sent file content that is not valid base64.",
                    "The provider API may have changed. Update Helmroom, or report this.",
                )
            })?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > max_bytes {
            return Err(too_large(max_bytes));
        }
        Ok(bytes)
    }

    /// Posts a lifecycle action and reads the sandbox it answers with.
    async fn action(
        &self,
        ctx: &DriverContext,
        what: &str,
        vm_id: &str,
        action: &str,
        body: Option<&Value>,
    ) -> Result<ActionEnvelope, CaptainError> {
        let mut request = self.request(
            ctx,
            reqwest::Method::POST,
            &["sandboxes", vm_id, action],
            &[],
        )?;
        if let Some(body) = body {
            request = request.json(body);
        }
        http_util::json(ctx, what, request, SLOW_REQUEST_TIMEOUT).await
    }

    /// Gives a sandbox a new display name. Says whether boat took it.
    // why: a name is a label, so a refusal is logged and never fails the work that asked for it
    async fn rename(&self, ctx: &DriverContext, vm_id: &str, name: &str) -> bool {
        let what = "Renaming the boat sandbox";
        let sent = match self.request(ctx, reqwest::Method::PATCH, &["sandboxes", vm_id], &[]) {
            Ok(request) => {
                http_util::ok(
                    ctx,
                    what,
                    request.json(&json!({ "name": name })),
                    REQUEST_TIMEOUT,
                )
                .await
            }
            Err(err) => Err(err),
        };
        match sent {
            Ok(()) => true,
            Err(err) => {
                tracing::debug!(
                    error = %http_util::lead_line(&err.message),
                    "boat kept its own name for a sandbox"
                );
                false
            }
        }
    }

    /// Starts the command detached and returns its process id, or `None` when cancelled first.
    async fn launch(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        spec: &ExecSpec,
        cancel: &CancelToken,
    ) -> Result<Option<String>, CaptainError> {
        let what = "Starting a command in the boat sandbox";
        let mut body = json!({ "command": shell_line(spec, false)?, "detached": true });
        if !spec.env.is_empty() {
            let mut env = Map::new();
            for (key, value) in &spec.env {
                if !is_env_name(key) {
                    return Err(invalid(
                        "A sandbox environment variable has a name a shell would not accept.",
                        "Use letters, digits and underscores, not starting with a digit.",
                    ));
                }
                env.insert(key.clone(), Value::String(value.clone()));
            }
            // why: boat keeps `env` out of its command history, so tokens go here and never into the command text
            body["env"] = Value::Object(env);
        }
        let build = || {
            Ok(self
                .request(
                    ctx,
                    reqwest::Method::POST,
                    &["sandboxes", vm_id, "commands"],
                    &[],
                )?
                .json(&body))
        };
        let Some(reply) = self
            .machine_call(ctx, what, &build, SLOW_REQUEST_TIMEOUT, Some(cancel))
            .await?
        else {
            return Ok(None);
        };
        let started: CommandStarted = http_util::parse_json(ctx, what, &reply.body)?;
        Ok(Some(started.process_id.to_string()))
    }

    /// Follows a detached command by byte offset until it ends, is cancelled or runs out of time.
    async fn follow(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        process_id: &str,
        spec: &ExecSpec,
        sink: &ExecSink,
        cancel: &CancelToken,
    ) -> Result<ExecOutcome, CaptainError> {
        let begun = Instant::now();
        let mut stdout_offset = 0u64;
        let mut stderr_offset = 0u64;
        let mut interval = POLL_MIN;
        let mut failed_polls = 0u32;
        loop {
            if cancel.is_cancelled() {
                self.stop_command(ctx, vm_id, process_id).await;
                return Ok(ExecOutcome::canceled());
            }
            if spec.timeout.is_some_and(|limit| begun.elapsed() >= limit) {
                self.stop_command(ctx, vm_id, process_id).await;
                return Ok(ExecOutcome::timed_out());
            }
            let status = match self
                .command_status(ctx, vm_id, process_id, stdout_offset, stderr_offset)
                .await
            {
                Ok(status) => {
                    failed_polls = 0;
                    status
                }
                Err(err) => {
                    failed_polls += 1;
                    // why: one dropped connection must not end a command that still runs fine in the sandbox, but a command boat no longer knows cannot come back
                    if err.code == ErrorCode::NotFound || failed_polls >= MAX_FAILED_POLLS {
                        self.stop_command(ctx, vm_id, process_id).await;
                        return Err(err);
                    }
                    tokio::select! {
                        () = tokio::time::sleep(POLL_MAX) => {}
                        () = cancel.cancelled() => {}
                    }
                    continue;
                }
            };
            let got_out = status.stdout.len();
            let got_err = status.stderr.len();
            stdout_offset = status
                .stdout_next_offset
                .unwrap_or_else(|| stdout_offset.saturating_add(got_out as u64));
            stderr_offset = status
                .stderr_next_offset
                .unwrap_or_else(|| stderr_offset.saturating_add(got_err as u64));
            let mut receiver_gone = false;
            if got_out > 0 {
                receiver_gone |=
                    !deliver(sink, cancel, ExecEvent::Stdout(status.stdout.into_bytes())).await;
            }
            if got_err > 0 && !receiver_gone {
                receiver_gone |=
                    !deliver(sink, cancel, ExecEvent::Stderr(status.stderr.into_bytes())).await;
            }
            if receiver_gone {
                // why: nobody reads the output any more, or the caller cancelled while it was handed over; either way the command is stopped
                self.stop_command(ctx, vm_id, process_id).await;
                return Ok(ExecOutcome::canceled());
            }
            let ended = match status.status.as_str() {
                "running" => false,
                "exited" => true,
                // why: `lost` means boat's agent restarted; `running` is then its best guess
                _ => !status.running,
            };
            let progressed = got_out > 0 || got_err > 0;
            // why: `more` without new bytes must not turn into a loop that never ends or never waits
            if ended && (!status.more || !progressed) {
                let fallback = if status.signal.is_some() { 137 } else { 1 };
                return Ok(ExecOutcome::exited(status.exit_code.unwrap_or(fallback)));
            }
            if progressed && (status.more || ended) {
                continue;
            }
            interval = if progressed {
                POLL_MIN
            } else {
                (interval + interval / 2).min(POLL_MAX)
            };
            // why: the wait never runs past the time limit, so a limit is kept to within one request
            let nap = spec.timeout.map_or(interval, |limit| {
                interval.min(limit.saturating_sub(begun.elapsed()))
            });
            tokio::select! {
                () = tokio::time::sleep(nap) => {}
                () = cancel.cancelled() => {}
            }
        }
    }
}

impl SandboxDriver for BoatDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::Boat
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let checked =
                match self.request(ctx, reqwest::Method::GET, &["sandboxes"], &[("limit", "1")]) {
                    Ok(request) => {
                        http_util::ok(
                            ctx,
                            "Checking the boat API key",
                            request,
                            Duration::from_secs(20),
                        )
                        .await
                    }
                    Err(err) => Err(err),
                };
            Ok(match checked {
                Ok(()) => ProbeReport::ok("boat is reachable and accepted the API key."),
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
            let mut body = Map::new();
            body.insert("name".to_string(), json!(spec.name));
            body.insert("ttlSeconds".to_string(), ttl_value(spec.ttl_secs));
            if let Some(machine) =
                machine_type(ctx.profile.extra_config_str("type").as_deref(), spec)?
            {
                body.insert("type".to_string(), json!(machine));
            }
            let labels = label_map(&spec.labels);
            if !labels.is_empty() {
                body.insert("labels".to_string(), Value::Object(labels));
            }
            // why: boat has no image field; a sandbox starts from a saved snapshot instead
            if let Some(from) = spec.image.as_deref().filter(|image| !image.is_empty()) {
                body.insert("from".to_string(), json!(from));
            }
            if spec.network_isolated {
                body.insert("network".to_string(), json!({ "mode": "deny" }));
            }
            let request = self
                .request(ctx, reqwest::Method::POST, &["sandboxes"], &[])?
                .json(&Value::Object(body));
            let reply: SandboxEnvelope = http_util::json(
                ctx,
                "Creating a boat sandbox",
                request,
                SLOW_REQUEST_TIMEOUT,
            )
            .await?;
            usable(vm_info(reply.sandbox))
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
            let Some(process_id) = self.launch(ctx, vm_id, spec, cancel).await? else {
                return Ok(ExecOutcome::canceled());
            };
            self.follow(ctx, vm_id, &process_id, spec, sink, cancel)
                .await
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
            if content.len() <= PART_BYTES {
                return self.write_file(ctx, vm_id, guest_path, content).await;
            }
            let dir = part_dir()?;
            let mut parts = Vec::new();
            for (index, part) in content.chunks(PART_BYTES).enumerate() {
                let path = format!("{dir}/{index:06}");
                self.write_file(ctx, vm_id, &path, part).await?;
                parts.push(path);
            }
            let script = format!(
                "set -e; mkdir -p \"$(dirname {target})\"; cat {parts} > {target}.helmroom-tmp; mv {target}.helmroom-tmp {target}; rm -rf {dir}",
                target = sh_quote(guest_path),
                parts = parts.join(" "),
            );
            self.run_script(ctx, vm_id, &script, "Joining an uploaded file")
                .await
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
            let what = "Downloading a file from the boat sandbox";
            let begun = Instant::now();
            let refused = loop {
                let request = self.request(
                    ctx,
                    reqwest::Method::GET,
                    &["sandboxes", vm_id, "artifacts"],
                    &[("path", guest_path)],
                )?;
                match self.fetch(ctx, what, request, max_bytes).await? {
                    Fetched::Body(body) => return Ok(body),
                    Fetched::TooLarge => return Err(too_large(max_bytes)),
                    Fetched::Refused(reply) => {
                        match not_ready_wait(&reply).filter(|_| begun.elapsed() < READY_WAIT) {
                            Some(wait) => tokio::time::sleep(wait).await,
                            None => break reply,
                        }
                    }
                }
            };
            if refused.status == reqwest::StatusCode::NOT_FOUND {
                return Err(http_util::status_error(
                    ctx,
                    what,
                    refused.status,
                    &refused.body,
                ));
            }
            // why: an API key may be allowed to read files but not to download artifacts, and the JSON file call serves the same bytes up to 5 MiB
            self.read_file_json(ctx, vm_id, guest_path, max_bytes).await
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let what = "Deleting the boat sandbox";
            let request = self
                .request(ctx, reqwest::Method::DELETE, &["sandboxes", vm_id], &[])?
                .header(BOAT_CONFIRM_DELETE_HEADER, vm_id);
            let reply = http_util::send(
                ctx,
                what,
                request,
                SLOW_REQUEST_TIMEOUT,
                http_util::MAX_REPLY_BYTES,
            )
            .await?;
            // why: a sandbox that is already gone is what destroy was asked to achieve
            if reply.status == reqwest::StatusCode::NOT_FOUND {
                return Ok(());
            }
            http_util::expect_success(ctx, what, reply).map(|_| ())
        })
    }

    fn pause<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let reply = self
                .action(ctx, "Stopping the boat sandbox", vm_id, "stop", None)
                .await?;
            let mut info = reply
                .sandbox
                .map_or_else(|| VmInfo::new(vm_id, vm_id, SandboxState::Stopped), vm_info);
            // why: boat accepted the stop, and the sandbox it echoes may still show the state from before
            info.state = SandboxState::Stopped;
            Ok(info)
        })
    }

    fn resume<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let begun = Instant::now();
            loop {
                let refused = match self
                    .action(ctx, "Resuming the boat sandbox", vm_id, "resume", None)
                    .await
                {
                    Ok(reply) => {
                        return Ok(reply.sandbox.map_or_else(
                            || VmInfo::new(vm_id, vm_id, SandboxState::Starting),
                            vm_info,
                        ));
                    }
                    Err(err) if err.code == ErrorCode::Conflict => err,
                    Err(err) => return Err(err),
                };
                // why: boat refuses a resume for a sandbox that is already coming up and for one whose disk is still being saved; the first is done, the second only needs a moment
                let current = self.inspect_checked(ctx, vm_id).await?;
                match current.state {
                    SandboxState::Running | SandboxState::Starting => return Ok(current),
                    SandboxState::Stopped if begun.elapsed() < STOP_WAIT => {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    _ => return Err(refused),
                }
            }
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
            let mut body = Map::new();
            // why: a fork never takes over the source's lifetime, so it is always sent
            body.insert("ttlSeconds".to_string(), ttl_value(spec.ttl_secs));
            if let Some(machine) =
                machine_type(ctx.profile.extra_config_str("type").as_deref(), spec)?
            {
                body.insert("type".to_string(), json!(machine));
            }
            let labels = label_map(&spec.labels);
            if !labels.is_empty() {
                body.insert("labels".to_string(), Value::Object(labels));
            }
            if spec.network_isolated {
                body.insert("network".to_string(), json!({ "mode": "deny" }));
            }
            let reply = self
                .action(
                    ctx,
                    "Forking the boat sandbox",
                    vm_id,
                    "fork",
                    Some(&Value::Object(body)),
                )
                .await?;
            let fork_id = reply.id;
            let mut info = reply.sandbox.map_or_else(
                || VmInfo::new(fork_id.clone(), fork_id.clone(), SandboxState::Starting),
                vm_info,
            );
            if info.vm_id.is_empty() {
                info.vm_id = fork_id;
            }
            let info = usable(info)?;
            // why: boat's fork call takes no name, so the copy is named in a second call
            if spec.name.is_empty() || info.name == spec.name {
                return Ok(info);
            }
            let renamed = self.rename(ctx, &info.vm_id, &spec.name).await;
            Ok(if renamed {
                VmInfo {
                    name: spec.name.clone(),
                    ..info
                }
            } else {
                info
            })
        })
    }

    fn expose_port<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        port: u16,
        public: bool,
    ) -> DriverFuture<'a, ExposedPort> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let request = self
                .request(
                    ctx,
                    reqwest::Method::POST,
                    &["sandboxes", vm_id, "host"],
                    &[],
                )?
                .json(&json!({ "port": port, "public": public }));
            let hosted: HostedPort = http_util::json(
                ctx,
                "Exposing a port of the boat sandbox",
                request,
                REQUEST_TIMEOUT,
            )
            .await?;
            if !hosted.url.starts_with("https://") {
                return Err(CaptainError::new(
                    ErrorCode::ProviderUnavailable,
                    "boat answered with a port address that is not https.",
                    "The provider API may have changed. Update Helmroom, or report this.",
                ));
            }
            Ok(ExposedPort {
                port,
                public: hosted.access.as_deref().map_or(public, |a| a == "public"),
                url: hosted.url,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sized(vcpu: Option<u32>, memory_mib: Option<u64>) -> CreateSpec {
        CreateSpec {
            vcpu,
            memory_mib,
            ..CreateSpec::default()
        }
    }

    #[test]
    fn the_smallest_machine_that_covers_the_request_is_picked() {
        let pick = |vcpu, memory| machine_type(None, &sized(vcpu, memory)).expect("type");
        assert_eq!(pick(None, None), None, "boat chooses when nothing is asked");
        assert_eq!(pick(Some(1), None), Some("small"));
        assert_eq!(pick(Some(2), Some(4_096)), Some("small"));
        assert_eq!(pick(Some(2), Some(4_097)), Some("default"));
        assert_eq!(pick(Some(3), Some(1_024)), Some("default"));
        assert_eq!(pick(None, Some(8_192)), Some("default"));
        assert_eq!(pick(Some(8), Some(8_192)), Some("large"));
        assert_eq!(pick(Some(4), Some(32_768)), Some("xlarge"));
        assert_eq!(pick(Some(64), Some(262_144)), Some("xlarge"));

        assert_eq!(
            machine_type(Some("large"), &sized(Some(1), None)).expect("forced"),
            Some("large")
        );
        assert!(machine_type(Some("huge; rm -rf"), &sized(None, None)).is_err());
    }

    #[test]
    fn boat_states_map_to_helmroom_states() {
        for raw in ["init", "provisioning", "provisioned", "cloning"] {
            assert_eq!(map_state(raw), SandboxState::Starting, "{raw}");
        }
        for raw in ["ready", "idle", "running"] {
            assert_eq!(map_state(raw), SandboxState::Running, "{raw}");
        }
        for raw in ["archiving", "archived"] {
            assert_eq!(map_state(raw), SandboxState::Stopped, "{raw}");
        }
        for raw in ["error", "cancelled", "", "something-new"] {
            assert_eq!(map_state(raw), SandboxState::Failed, "{raw}");
        }
    }

    #[test]
    fn only_labels_boat_accepts_are_sent() {
        let labels = vec![
            ("helmroom.mission".to_string(), "m-1".to_string()),
            ("-bad-start".to_string(), "x".to_string()),
            ("has space".to_string(), "x".to_string()),
            ("too-long-value".to_string(), "v".repeat(257)),
            ("team/owner_1".to_string(), "ops".to_string()),
        ];
        let map = label_map(&labels);
        assert_eq!(
            Value::Object(map),
            json!({ "helmroom.mission": "m-1", "team/owner_1": "ops" })
        );
        let many: Vec<(String, String)> = (0..40)
            .map(|i| (format!("k{i}"), "v".to_string()))
            .collect();
        assert_eq!(label_map(&many).len(), MAX_LABELS);
    }

    #[test]
    fn only_documented_not_ready_answers_are_waited_out() {
        let reply = |status: u16, body: Value| HttpReply {
            status: reqwest::StatusCode::from_u16(status).expect("status"),
            body: body.to_string().into_bytes(),
        };
        let restoring = reply(
            409,
            json!({ "code": "sandbox_restoring", "error": { "details": { "retryable": true, "retryAfter": 3 } } }),
        );
        assert_eq!(not_ready_wait(&restoring), Some(Duration::from_secs(3)));
        let starting = reply(409, json!({ "code": "boat_starting" }));
        assert_eq!(not_ready_wait(&starting), Some(Duration::from_secs(2)));
        let flagged = reply(
            409,
            json!({ "code": "sandbox_direct_failed", "error": { "details": { "retryable": true, "retryAfter": 900 } } }),
        );
        assert_eq!(not_ready_wait(&flagged), Some(Duration::from_secs(10)));
        // why: when boat does not say a call is safe to repeat, the command may already run, so it is never sent twice
        let unsure = reply(
            409,
            json!({ "code": "sandbox_direct_failed", "error": { "details": { "retryable": false } } }),
        );
        assert_eq!(not_ready_wait(&unsure), None);
        assert_eq!(
            not_ready_wait(&reply(409, json!({ "code": "machine_not_running" }))),
            None
        );
        assert_eq!(
            not_ready_wait(&reply(504, json!({ "code": "sandbox_restoring" }))),
            None
        );
    }
}
