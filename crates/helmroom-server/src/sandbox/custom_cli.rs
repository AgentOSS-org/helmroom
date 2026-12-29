//! Driver for a sandbox provider that ships its own program: Helmroom runs `helmroom-sandbox-<name> <verb>` and talks JSON over its stdin and stdout.
// why: a provider nobody built in still plugs in without a change to Helmroom, and because the program gets one JSON request on stdin, never arguments, nothing a caller controls can become an option or a shell word on the host

use std::time::Duration;

use base64::Engine as _;
use helmroom_core::sandbox::{
    SandboxCapabilities, SandboxKind, SandboxState, validate_guest_path,
    validate_sandbox_auth_env_var, validate_sandbox_cli_command, validate_sandbox_endpoint_url,
    validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use serde::Deserialize;
use serde_json::{Value, json};

use self::cli_proc::{Captured, CliCommand, CliEnd, Flow, OutputHandler, run_captured, run_cli};
use super::http_util::LineBuffer;
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecEvent, ExecOutcome, ExecSink,
    ExecSpec, ExposedPort, ProbeReport, SandboxDriver, SnapshotInfo, VmInfo, is_env_name,
    unsupported,
};

/// The protocol version sent in every request and in `HELMROOM_SANDBOX_PROTOCOL`.
pub const CUSTOM_CLI_PROTOCOL: u32 = 1;
/// The largest file moved in one `upload` or `download`, before base64.
pub const CUSTOM_CLI_MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// The largest reply read from any verb that does not carry a file.
const MAX_REPLY_BYTES: usize = 1024 * 1024;
/// How long the program gets to report a timeout itself before Helmroom stops it.
const EXEC_TIMEOUT_GRACE: Duration = Duration::from_secs(3);

/// Runs programs on the Helmroom host for the two CLI-backed drivers: no shell, a scrubbed environment, a time limit and a process group that is killed as a whole.
pub(super) mod cli_proc {
    use std::future::Future;
    use std::process::Stdio;
    use std::time::Duration;

    use helmroom_core::{CaptainError, ErrorCode};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
    use tokio::process::{Child, Command};
    use tokio::time::Instant;

    use crate::sandbox::{CancelToken, DriverContext};

    /// The only variables of the daemon a driver program inherits.
    // why: the daemon's environment holds Helmroom tokens and provider keys, and a driver program has no business seeing them
    #[cfg(not(windows))]
    const PASSED_ENV: &[&str] = &["PATH", "HOME", "LANG", "LC_ALL", "TMPDIR"];
    #[cfg(windows)]
    const PASSED_ENV: &[&str] = &[
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "COMSPEC",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
    ];

    /// How long the pipes of a program that already exited are still read.
    const PIPE_GRACE: Duration = Duration::from_secs(2);
    const MAX_STDERR_BYTES: usize = 64 * 1024;
    const DEFAULT_CALL_TIMEOUT_SECS: u64 = 60;

    /// One program to run. `Debug` shows neither the environment values nor what goes to stdin.
    pub struct CliCommand {
        pub program: String,
        pub args: Vec<String>,
        /// Added on top of the scrubbed environment.
        pub envs: Vec<(String, String)>,
        pub stdin: Option<Vec<u8>>,
        pub timeout: Option<Duration>,
    }

    impl std::fmt::Debug for CliCommand {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("CliCommand")
                .field("program", &self.program)
                .field("args", &self.args)
                .field(
                    "envs",
                    &self
                        .envs
                        .iter()
                        .map(|(k, _)| k.as_str())
                        .collect::<Vec<_>>(),
                )
                .field("stdin_bytes", &self.stdin.as_ref().map(Vec::len))
                .field("timeout", &self.timeout)
                .finish()
        }
    }

    /// What an output handler wants next.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Flow {
        Continue,
        /// Stop the program; nobody wants the rest of its output.
        Stop,
    }

    /// Receives a program's output while it runs.
    pub trait OutputHandler: Send {
        fn stdout(
            &mut self,
            bytes: &[u8],
        ) -> impl Future<Output = Result<Flow, CaptainError>> + Send;
        fn stderr(
            &mut self,
            bytes: &[u8],
        ) -> impl Future<Output = Result<Flow, CaptainError>> + Send;
    }

    /// How a program run ended.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CliEnd {
        /// The exit code; `None` when a signal ended it.
        Exited(Option<i32>),
        TimedOut,
        /// Cancelled, or stopped because the handler asked for it.
        Cancelled,
    }

    /// Everything a program printed.
    #[derive(Debug)]
    pub struct Captured {
        pub exit_code: Option<i32>,
        pub stdout: Vec<u8>,
        pub stderr: Vec<u8>,
    }

    fn unavailable(message: String, hint: &str) -> CaptainError {
        CaptainError::new(ErrorCode::ProviderUnavailable, message, hint)
    }

    /// The limit for one ordinary call: `cli_timeout_secs` from the profile's extra settings, else 60 seconds.
    pub fn call_timeout(ctx: &DriverContext) -> Duration {
        let configured =
            serde_json::from_str::<serde_json::Value>(ctx.profile.extra_config_json.trim())
                .ok()
                .and_then(|config| {
                    let value = config.get("cli_timeout_secs")?;
                    value
                        .as_u64()
                        .or_else(|| value.as_str()?.trim().parse().ok())
                });
        Duration::from_secs(
            configured
                .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS)
                .clamp(1, 3_600),
        )
    }

    /// The limit for a call that boots, copies or snapshots a VM, or moves a file.
    pub fn slow_call_timeout(ctx: &DriverContext) -> Duration {
        call_timeout(ctx).saturating_mul(5)
    }

    /// A short single-line piece of program output that is safe to show: no control characters, no credential.
    pub fn excerpt(ctx: &DriverContext, bytes: &[u8]) -> String {
        let text = String::from_utf8_lossy(bytes);
        let flat: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(300)
            .collect();
        ctx.redact(flat.trim())
    }

    async fn spawn(what: &str, cmd: &CliCommand) -> Result<Child, CaptainError> {
        let mut attempt = 0u8;
        loop {
            let mut command = Command::new(&cmd.program);
            command.args(&cmd.args).env_clear();
            for name in PASSED_ENV {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
            for (key, value) in &cmd.envs {
                command.env(key, value);
            }
            command
                .stdin(if cmd.stdin.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            // why: the program and everything it starts share one group, so a cancel or a timeout stops all of it with one signal
            #[cfg(unix)]
            command.process_group(0);
            // why: without this flag every call would flash a console window on Windows
            #[cfg(windows)]
            command.creation_flags(0x0800_0000);
            match command.spawn() {
                Ok(child) => return Ok(child),
                // why: a program that is being replaced right now reports "text file busy" for an instant
                Err(err) if err.raw_os_error() == Some(26) && attempt < 5 => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(unavailable(
                        format!(
                            "{what} failed: the program `{}` was not found on the Helmroom host.",
                            cmd.program
                        ),
                        "Install it where the daemon's PATH finds it, or set cli_command on the sandbox profile to its absolute path.",
                    ));
                }
                Err(err) => {
                    return Err(unavailable(
                        format!(
                            "{what} failed: the program `{}` could not be started: {err}",
                            cmd.program
                        ),
                        "Check that the daemon's user may execute it.",
                    ));
                }
            }
        }
    }

    #[cfg(unix)]
    async fn signal_group(pid: u32, signal: &str) {
        let group = format!("-{pid}");
        let _ = Command::new("kill")
            .args([signal, "--", &group])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }

    /// Stops a program and everything in its process group: asks first, then forces.
    pub async fn kill_group(child: &mut Child) {
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            signal_group(pid, "-TERM").await;
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            // why: the leader may be gone while something it started ignores TERM
            signal_group(pid, "-KILL").await;
        }
        #[cfg(windows)]
        if let Some(pid) = child.id() {
            let mut cmd = Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000);
            let _ = cmd.status().await;
        }
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    }

    async fn read_pipe<R: AsyncRead + Unpin>(
        pipe: &mut Option<R>,
        buf: &mut [u8],
    ) -> std::io::Result<usize> {
        match pipe {
            Some(pipe) => pipe.read(buf).await,
            None => std::future::pending().await,
        }
    }

    async fn sleep_until_opt(deadline: Option<Instant>) {
        match deadline {
            Some(deadline) => tokio::time::sleep_until(deadline).await,
            None => std::future::pending().await,
        }
    }

    async fn cancelled_opt(cancel: Option<&CancelToken>) {
        match cancel {
            Some(cancel) => cancel.cancelled().await,
            None => std::future::pending().await,
        }
    }

    enum Step {
        Stdout(std::io::Result<usize>),
        Stderr(std::io::Result<usize>),
        Exit(Option<i32>),
        Deadline,
        Cancel,
        PipeGrace,
    }

    /// Runs a program, handing its output to `handler` as it appears, until it ends, runs out of time or is cancelled.
    pub async fn run_cli<H: OutputHandler>(
        what: &str,
        mut cmd: CliCommand,
        cancel: Option<&CancelToken>,
        handler: &mut H,
    ) -> Result<CliEnd, CaptainError> {
        let mut child = spawn(what, &cmd).await?;
        if let Some(mut pipe) = child.stdin.take() {
            let input = cmd.stdin.take().unwrap_or_default();
            // why: writing in the background keeps a program that prints before it reads from blocking both sides
            tokio::spawn(async move {
                let _ = pipe.write_all(&input).await;
                let _ = pipe.shutdown().await;
            });
        }
        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let deadline = cmd.timeout.map(|limit| Instant::now() + limit);
        let mut exit: Option<Option<i32>> = None;
        let mut pipe_grace: Option<Instant> = None;
        let mut out_buf = vec![0u8; 32 * 1024];
        let mut err_buf = vec![0u8; 8 * 1024];
        loop {
            if exit.is_some() && stdout.is_none() && stderr.is_none() {
                break;
            }
            let running = exit.is_none();
            let step = tokio::select! {
                read = read_pipe(&mut stdout, &mut out_buf) => Step::Stdout(read),
                read = read_pipe(&mut stderr, &mut err_buf) => Step::Stderr(read),
                status = child.wait(), if running => Step::Exit(status.ok().and_then(|s| s.code())),
                () = sleep_until_opt(deadline), if running => Step::Deadline,
                () = cancelled_opt(cancel), if running => Step::Cancel,
                () = sleep_until_opt(pipe_grace) => Step::PipeGrace,
            };
            let flow = match step {
                Step::Stdout(Ok(n)) if n > 0 => handler.stdout(&out_buf[..n]).await,
                Step::Stdout(_) => {
                    stdout = None;
                    Ok(Flow::Continue)
                }
                Step::Stderr(Ok(n)) if n > 0 => handler.stderr(&err_buf[..n]).await,
                Step::Stderr(_) => {
                    stderr = None;
                    Ok(Flow::Continue)
                }
                Step::Exit(code) => {
                    exit = Some(code);
                    pipe_grace = Some(Instant::now() + PIPE_GRACE);
                    Ok(Flow::Continue)
                }
                Step::Deadline => {
                    kill_group(&mut child).await;
                    return Ok(CliEnd::TimedOut);
                }
                Step::Cancel => {
                    kill_group(&mut child).await;
                    return Ok(CliEnd::Cancelled);
                }
                // why: something the program started still holds its pipes open; what it prints from here on is not the program's answer
                Step::PipeGrace => break,
            };
            match flow {
                Ok(Flow::Continue) => {}
                Ok(Flow::Stop) => {
                    kill_group(&mut child).await;
                    return Ok(CliEnd::Cancelled);
                }
                Err(err) => {
                    kill_group(&mut child).await;
                    return Err(err);
                }
            }
        }
        Ok(CliEnd::Exited(exit.flatten()))
    }

    struct Capture {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        max_stdout: usize,
        overflowed: bool,
    }

    impl OutputHandler for Capture {
        async fn stdout(&mut self, bytes: &[u8]) -> Result<Flow, CaptainError> {
            if self.stdout.len().saturating_add(bytes.len()) > self.max_stdout {
                self.overflowed = true;
                return Ok(Flow::Stop);
            }
            self.stdout.extend_from_slice(bytes);
            Ok(Flow::Continue)
        }

        async fn stderr(&mut self, bytes: &[u8]) -> Result<Flow, CaptainError> {
            let room = MAX_STDERR_BYTES.saturating_sub(self.stderr.len());
            self.stderr
                .extend_from_slice(&bytes[..bytes.len().min(room)]);
            Ok(Flow::Continue)
        }
    }

    /// Runs a program to its end and returns what it printed. Printing more than `max_stdout` bytes stops it and returns `overflow()`.
    pub async fn run_captured(
        what: &str,
        cmd: CliCommand,
        max_stdout: usize,
        overflow: impl FnOnce() -> CaptainError,
    ) -> Result<Captured, CaptainError> {
        let program = cmd.program.clone();
        let limit = cmd.timeout;
        let mut capture = Capture {
            stdout: Vec::new(),
            stderr: Vec::new(),
            max_stdout,
            overflowed: false,
        };
        match run_cli(what, cmd, None, &mut capture).await? {
            CliEnd::Exited(exit_code) => Ok(Captured {
                exit_code,
                stdout: capture.stdout,
                stderr: capture.stderr,
            }),
            CliEnd::TimedOut => Err(unavailable(
                format!(
                    "{what} failed: `{program}` did not finish within {} seconds.",
                    limit.map_or(0, |l| l.as_secs())
                ),
                "Try again; raise cli_timeout_secs in the sandbox profile's extra settings if the provider is just slow.",
            )),
            CliEnd::Cancelled if capture.overflowed => Err(overflow()),
            CliEnd::Cancelled => Err(unavailable(
                format!("{what} failed: `{program}` was stopped."),
                "Try again.",
            )),
        }
    }
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn unavailable(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "Check the sandbox driver program; it must follow the custom_cli protocol in docs/SANDBOXES.md.",
    )
}

fn too_large(max_bytes: u64) -> CaptainError {
    invalid(
        format!("The file in the sandbox is larger than {max_bytes} bytes."),
        "Large files stay in the sandbox; copy them out another way.",
    )
}

fn program(ctx: &DriverContext) -> Result<String, CaptainError> {
    validate_sandbox_cli_command(SandboxKind::CustomCli, &ctx.profile.cli_command)
}

fn envs(ctx: &DriverContext) -> Result<Vec<(String, String)>, CaptainError> {
    let mut envs = vec![(
        "HELMROOM_SANDBOX_PROTOCOL".to_string(),
        CUSTOM_CLI_PROTOCOL.to_string(),
    )];
    if let Some(secret) = ctx.secret() {
        let name = validate_sandbox_auth_env_var(ctx.profile.effective_auth_env_var())?;
        envs.push((name, secret.to_string()));
    }
    Ok(envs)
}

/// The request every verb sends: who is asking, plus the verb's own fields.
fn request(ctx: &DriverContext, verb: &str, fields: Value) -> Result<Vec<u8>, CaptainError> {
    let endpoint = ctx.profile.endpoint_url.trim();
    if !endpoint.is_empty() {
        validate_sandbox_endpoint_url(endpoint)?;
    }
    let extra = serde_json::from_str::<Value>(ctx.profile.extra_config_json.trim())
        .ok()
        .filter(Value::is_object)
        .unwrap_or(Value::Null);
    let mut body = json!({
        "protocol": CUSTOM_CLI_PROTOCOL,
        "verb": verb,
        "profile": {
            "id": ctx.profile.id.as_str(),
            "name": ctx.profile.name,
            "endpoint_url": endpoint,
            "default_image": ctx.profile.default_image,
            "network_isolated": ctx.profile.network_isolated,
            "extra_config": extra,
        },
    });
    if let (Some(body), Value::Object(fields)) = (body.as_object_mut(), fields) {
        body.extend(fields);
    }
    serde_json::to_vec(&body).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The sandbox driver request could not be written: {err}"),
            "Report this.",
        )
    })
}

/// Turns the `error` object of a reply into an error, keeping only a short redacted message.
fn reply_error(ctx: &DriverContext, what: &str, error: &Value) -> CaptainError {
    let said = cli_proc::excerpt(
        ctx,
        error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the driver gave no reason")
            .as_bytes(),
    );
    let message = format!("{what} failed: {said}");
    match error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "not_found" => CaptainError::new(
            ErrorCode::NotFound,
            message,
            "The VM or file no longer exists at the provider.",
        ),
        "unsupported" => invalid(
            message,
            "Pick a sandbox profile whose capabilities include it.",
        ),
        "invalid_input" => invalid(message, "Check the sandbox profile's settings."),
        "conflict" => CaptainError::new(
            ErrorCode::Conflict,
            message,
            "The VM is busy or in another state. Try again shortly.",
        ),
        "rate_limited" => CaptainError::new(
            ErrorCode::RateLimited,
            message,
            "The provider is rate limiting. Try again shortly.",
        ),
        _ => CaptainError::new(
            ErrorCode::ProviderUnavailable,
            message,
            "Try again; if it keeps failing, check the sandbox driver program and its provider.",
        ),
    }
}

fn interpret_reply(
    ctx: &DriverContext,
    what: &str,
    program: &str,
    captured: &Captured,
) -> Result<Value, CaptainError> {
    let parsed = serde_json::from_slice::<Value>(&captured.stdout)
        .ok()
        .filter(Value::is_object);
    if let Some(reply) = &parsed
        && reply.get("ok").and_then(Value::as_bool) == Some(false)
    {
        return Err(reply_error(
            ctx,
            what,
            reply.get("error").unwrap_or(&Value::Null),
        ));
    }
    if captured.exit_code != Some(0) {
        let code = captured
            .exit_code
            .map_or_else(|| "a signal".to_string(), |c| format!("exit code {c}"));
        let said = cli_proc::excerpt(ctx, &captured.stderr);
        let said = if said.is_empty() {
            String::new()
        } else {
            format!(": {said}")
        };
        return Err(unavailable(format!(
            "{what} failed: `{program}` ended with {code}{said}"
        )));
    }
    match parsed {
        Some(reply) if reply.get("ok").and_then(Value::as_bool) == Some(true) => Ok(reply),
        _ => Err(unavailable(format!(
            "{what} failed: `{program}` did not answer with the JSON reply the protocol requires."
        ))),
    }
}

#[derive(Debug, Deserialize)]
struct VmReply {
    id: String,
    #[serde(default)]
    name: String,
    state: String,
    #[serde(default)]
    preview_url: Option<String>,
    #[serde(default)]
    vcpu: Option<u32>,
    #[serde(default)]
    memory_mib: Option<u64>,
    #[serde(default)]
    disk_gib: Option<u64>,
}

/// An address a driver reported, kept only when it is a plain web address.
// why: the address is shown to people as a link, so anything but http and https is dropped
fn web_url(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.to_string())
}

fn vm_from(what: &str, reply: &Value) -> Result<VmInfo, CaptainError> {
    let unexpected = |why: &str| unavailable(format!("{what} failed: {why}"));
    let vm: VmReply = reply
        .get("vm")
        .cloned()
        .and_then(|vm| serde_json::from_value(vm).ok())
        .ok_or_else(|| unexpected("the driver's reply has no usable `vm` object."))?;
    // why: the id is stored and sent back to the program later, so one that could not be a safe argument is refused here
    validate_sandbox_vm_ref(&vm.id).map_err(|_| {
        unexpected("the driver returned a VM id with characters that are not allowed.")
    })?;
    let state = SandboxState::parse(vm.state.trim())
        .map_err(|_| unexpected("the driver returned a VM state the protocol does not define."))?;
    let name: String = vm
        .name
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect();
    Ok(VmInfo {
        name: if name.trim().is_empty() {
            vm.id.clone()
        } else {
            name
        },
        vm_id: vm.id,
        state,
        preview_url: vm.preview_url.as_deref().and_then(web_url),
        vcpu: vm.vcpu,
        memory_mib: vm.memory_mib,
        disk_gib: vm.disk_gib,
    })
}

fn spec_json(spec: &CreateSpec) -> Result<Value, CaptainError> {
    validate_sandbox_vm_ref(&spec.name)?;
    let labels: serde_json::Map<String, Value> = spec
        .labels
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())))
        .collect();
    Ok(json!({
        "name": spec.name,
        "image": spec.image.as_deref().filter(|image| !image.is_empty()),
        "vcpu": spec.vcpu,
        "memory_mib": spec.memory_mib,
        "disk_gib": spec.disk_gib,
        "idle_pause_secs": spec.idle_pause_secs,
        "ttl_secs": spec.ttl_secs,
        "network_isolated": spec.network_isolated,
        "labels": labels,
    }))
}

/// Reads the event lines an `exec` prints and passes the guest's output on.
struct ExecEvents<'a> {
    ctx: &'a DriverContext,
    what: &'a str,
    sink: &'a ExecSink,
    lines: LineBuffer,
    outcome: Option<ExecOutcome>,
    diagnostics: Vec<u8>,
}

impl ExecEvents<'_> {
    async fn line(&mut self, line: &[u8]) -> Result<Flow, CaptainError> {
        // why: once the command ended, anything further is not part of its output
        if self.outcome.is_some() || line.iter().all(u8::is_ascii_whitespace) {
            return Ok(Flow::Continue);
        }
        let what = self.what;
        let bad = |why: &str| unavailable(format!("{what} failed: {why}"));
        let event: Value = serde_json::from_slice(line)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| bad("the driver printed an event that is not a JSON object."))?;
        let data = |event: &Value| {
            base64::engine::general_purpose::STANDARD
                .decode(
                    event
                        .get("data_b64")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
                .map_err(|_| bad("the driver sent output that is not valid base64."))
        };
        let sent = match event.get("type").and_then(Value::as_str) {
            Some("stdout") => self.sink.send(ExecEvent::Stdout(data(&event)?)).await,
            Some("stderr") => self.sink.send(ExecEvent::Stderr(data(&event)?)).await,
            Some("exit") => {
                let exit_code = event
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok())
                    .ok_or_else(|| bad("the driver's exit event has no exit_code."))?;
                self.outcome = Some(ExecOutcome {
                    exit_code,
                    timed_out: event.get("timed_out").and_then(Value::as_bool) == Some(true),
                    canceled: false,
                });
                return Ok(Flow::Continue);
            }
            Some("error") => return Err(reply_error(self.ctx, what, &event)),
            // why: a newer driver may send event kinds this version does not know
            _ => return Ok(Flow::Continue),
        };
        Ok(if sent.is_ok() {
            Flow::Continue
        } else {
            Flow::Stop
        })
    }
}

impl OutputHandler for ExecEvents<'_> {
    async fn stdout(&mut self, bytes: &[u8]) -> Result<Flow, CaptainError> {
        for line in self.lines.push(bytes)? {
            if self.line(&line).await? == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }

    async fn stderr(&mut self, bytes: &[u8]) -> Result<Flow, CaptainError> {
        // why: the program's own stderr is its diagnostics, kept only to explain a failure
        let room = 4_096usize.saturating_sub(self.diagnostics.len());
        self.diagnostics
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
        Ok(Flow::Continue)
    }
}

/// Runs the profile's `helmroom-sandbox-<name>` program, one process per call.
#[derive(Debug, Clone, Default)]
pub struct CustomCliDriver;

impl CustomCliDriver {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    async fn call(
        &self,
        ctx: &DriverContext,
        verb: &str,
        what: &str,
        fields: Value,
        timeout: Duration,
        max_reply: usize,
    ) -> Result<Value, CaptainError> {
        let program = program(ctx)?;
        let cmd = CliCommand {
            program: program.clone(),
            args: vec![verb.to_string()],
            envs: envs(ctx)?,
            stdin: Some(request(ctx, verb, fields)?),
            timeout: Some(timeout),
        };
        let captured = run_captured(what, cmd, max_reply, || {
            unavailable(format!(
                "{what} failed: `{program}` printed more than {max_reply} bytes."
            ))
        })
        .await?;
        interpret_reply(ctx, what, &program, &captured)
    }

    async fn vm_call(
        &self,
        ctx: &DriverContext,
        verb: &str,
        what: &str,
        fields: Value,
        timeout: Duration,
    ) -> Result<VmInfo, CaptainError> {
        let reply = self
            .call(ctx, verb, what, fields, timeout, MAX_REPLY_BYTES)
            .await?;
        vm_from(what, &reply)
    }
}

impl SandboxDriver for CustomCliDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::CustomCli
    }

    /// Nothing until a probe says otherwise: what a profile's program can do is stored on the profile.
    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities::NONE
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let reply = match self
                .call(
                    ctx,
                    "probe",
                    "Checking the sandbox driver",
                    json!({}),
                    cli_proc::call_timeout(ctx).min(Duration::from_secs(30)),
                    MAX_REPLY_BYTES,
                )
                .await
            {
                Ok(reply) => reply,
                Err(err) => return Ok(ProbeReport::failed(err.message)),
            };
            let text = |key: &str| {
                reply
                    .get(key)
                    .and_then(Value::as_str)
                    .map(|raw| cli_proc::excerpt(ctx, raw.as_bytes()))
                    .filter(|clean| !clean.is_empty())
            };
            let version = text("version");
            if let Some(spoken) = reply.get("protocol").and_then(Value::as_u64)
                && spoken != u64::from(CUSTOM_CLI_PROTOCOL)
            {
                return Ok(ProbeReport {
                    version,
                    ..ProbeReport::failed(format!(
                        "The driver speaks protocol {spoken} but Helmroom speaks {CUSTOM_CLI_PROTOCOL}."
                    ))
                });
            }
            // why: an ability the driver did not name stays off
            let mut capabilities = reply
                .get("capabilities")
                .cloned()
                .and_then(|caps| serde_json::from_value::<SandboxCapabilities>(caps).ok())
                .unwrap_or(SandboxCapabilities::NONE);
            // why: a driver that can put a snapshot back can save one, whether or not it said so
            capabilities.snapshot = capabilities.can_snapshot();
            Ok(ProbeReport {
                ok: true,
                detail: text("detail")
                    .unwrap_or_else(|| "The sandbox driver answered.".to_string()),
                version,
                capabilities: Some(capabilities),
            })
        })
    }

    fn create<'a>(
        &'a self,
        ctx: &'a DriverContext,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let fields = json!({ "spec": spec_json(spec)? });
            self.vm_call(
                ctx,
                "create",
                "Creating a sandbox VM",
                fields,
                cli_proc::slow_call_timeout(ctx),
            )
            .await
        })
    }

    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.vm_call(
                ctx,
                "inspect",
                "Reading the sandbox VM",
                json!({ "vm_id": vm_id }),
                cli_proc::call_timeout(ctx),
            )
            .await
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
            let what = "Running a command in the sandbox VM";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            if let Some(cwd) = spec.cwd.as_deref() {
                validate_guest_path(cwd)?;
            }
            if spec.argv.is_empty() {
                return Err(invalid(
                    "A sandbox command needs a program to run.",
                    "Pass at least one argument.",
                ));
            }
            let mut env = serde_json::Map::new();
            for (key, value) in &spec.env {
                if !is_env_name(key) {
                    return Err(invalid(
                        "A sandbox environment variable has a name a shell would not accept.",
                        "Use letters, digits and underscores, not starting with a digit.",
                    ));
                }
                env.insert(key.clone(), Value::String(value.clone()));
            }
            // why: the program takes whole seconds, so a shorter limit is rounded up instead of becoming "no limit"
            let timeout_secs = spec.timeout.map(|limit| {
                limit
                    .as_secs()
                    .saturating_add(u64::from(limit.subsec_nanos() > 0))
                    .max(1)
            });
            let fields = json!({
                "vm_id": vm_id,
                "argv": spec.argv,
                "cwd": spec.cwd,
                "env": env,
                "timeout_secs": timeout_secs,
            });
            let program = program(ctx)?;
            let cmd = CliCommand {
                program: program.clone(),
                args: vec!["exec".to_string()],
                envs: envs(ctx)?,
                // why: the arguments hold the prompt and the environment holds tokens, so both travel on stdin where no process listing shows them
                stdin: Some(request(ctx, "exec", fields)?),
                // why: the program is told the limit and should report the timeout itself; this only stops one that does not
                timeout: timeout_secs
                    .map(|secs| Duration::from_secs(secs).saturating_add(EXEC_TIMEOUT_GRACE)),
            };
            let mut events = ExecEvents {
                ctx,
                what,
                sink,
                lines: LineBuffer::default(),
                outcome: None,
                diagnostics: Vec::new(),
            };
            let end = run_cli(what, cmd, Some(cancel), &mut events).await?;
            if let Some(rest) = std::mem::take(&mut events.lines).finish() {
                events.line(&rest).await?;
            }
            // why: a command that already reported its end did end, whatever happened to the program afterwards
            if let Some(outcome) = events.outcome {
                return Ok(outcome);
            }
            match end {
                CliEnd::Cancelled => Ok(ExecOutcome::canceled()),
                CliEnd::TimedOut => Ok(ExecOutcome::timed_out()),
                CliEnd::Exited(code) => {
                    let code =
                        code.map_or_else(|| "a signal".to_string(), |c| format!("exit code {c}"));
                    let said = cli_proc::excerpt(ctx, &events.diagnostics);
                    let said = if said.is_empty() {
                        String::new()
                    } else {
                        format!(": {said}")
                    };
                    Err(unavailable(format!(
                        "{what} failed: `{program}` ended with {code} without an exit event{said}"
                    )))
                }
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
            if content.len() > CUSTOM_CLI_MAX_FILE_BYTES {
                return Err(invalid(
                    format!(
                        "The file is larger than {CUSTOM_CLI_MAX_FILE_BYTES} bytes, the most a custom_cli driver moves at once."
                    ),
                    "Keep large files out of the synced workspace.",
                ));
            }
            let fields = json!({
                "vm_id": vm_id,
                "path": guest_path,
                "content_b64": base64::engine::general_purpose::STANDARD.encode(content),
            });
            self.call(
                ctx,
                "upload",
                "Writing a file in the sandbox VM",
                fields,
                cli_proc::slow_call_timeout(ctx),
                MAX_REPLY_BYTES,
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
            let what = "Reading a file from the sandbox VM";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let limit = usize::try_from(max_bytes)
                .unwrap_or(usize::MAX)
                .min(CUSTOM_CLI_MAX_FILE_BYTES);
            let fields = json!({ "vm_id": vm_id, "path": guest_path, "max_bytes": limit });
            let program = program(ctx)?;
            let cmd = CliCommand {
                program: program.clone(),
                args: vec!["download".to_string()],
                envs: envs(ctx)?,
                stdin: Some(request(ctx, "download", fields)?),
                timeout: Some(cli_proc::slow_call_timeout(ctx)),
            };
            // why: the reply is the file in base64 inside JSON, so its size limit follows from the file's
            let max_reply = limit
                .div_ceil(3)
                .saturating_mul(4)
                .saturating_add(64 * 1024);
            let captured = run_captured(what, cmd, max_reply, || too_large(max_bytes)).await?;
            let reply = interpret_reply(ctx, what, &program, &captured)?;
            let content = base64::engine::general_purpose::STANDARD
                .decode(
                    reply
                        .get("content_b64")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
                .map_err(|_| {
                    unavailable(format!(
                        "{what} failed: the driver sent file content that is not valid base64."
                    ))
                })?;
            if content.len() as u64 > max_bytes || content.len() > limit {
                return Err(too_large(max_bytes));
            }
            Ok(content)
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            match self
                .call(
                    ctx,
                    "destroy",
                    "Destroying the sandbox VM",
                    json!({ "vm_id": vm_id }),
                    cli_proc::slow_call_timeout(ctx),
                    MAX_REPLY_BYTES,
                )
                .await
            {
                // why: a VM that is already gone is what destroy was asked to achieve
                Err(err) if err.code == ErrorCode::NotFound => Ok(()),
                other => other.map(|_| ()),
            }
        })
    }

    fn pause<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            // why: until a probe stored what the program can do, every optional verb is refused without running anything
            if !ctx.profile.capabilities.pause_resume {
                return Err(unsupported(SandboxKind::CustomCli, "pause"));
            }
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.vm_call(
                ctx,
                "pause",
                "Pausing the sandbox VM",
                json!({ "vm_id": vm_id }),
                cli_proc::slow_call_timeout(ctx),
            )
            .await
        })
    }

    fn resume<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            if !ctx.profile.capabilities.pause_resume {
                return Err(unsupported(SandboxKind::CustomCli, "resume"));
            }
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.vm_call(
                ctx,
                "resume",
                "Resuming the sandbox VM",
                json!({ "vm_id": vm_id }),
                cli_proc::slow_call_timeout(ctx),
            )
            .await
        })
    }

    fn fork<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            if !ctx.profile.capabilities.fork {
                return Err(unsupported(SandboxKind::CustomCli, "fork"));
            }
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let fields = json!({ "vm_id": vm_id, "spec": spec_json(spec)? });
            self.vm_call(
                ctx,
                "fork",
                "Forking the sandbox VM",
                fields,
                cli_proc::slow_call_timeout(ctx),
            )
            .await
        })
    }

    fn snapshot<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        name: &'a str,
    ) -> DriverFuture<'a, SnapshotInfo> {
        Box::pin(async move {
            let what = "Snapshotting the sandbox VM";
            if !ctx.profile.capabilities.can_snapshot() {
                return Err(unsupported(SandboxKind::CustomCli, "snapshots"));
            }
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let name = validate_sandbox_vm_ref(name)?;
            let reply = self
                .call(
                    ctx,
                    "snapshot",
                    what,
                    json!({ "vm_id": vm_id, "name": name }),
                    cli_proc::slow_call_timeout(ctx),
                    MAX_REPLY_BYTES,
                )
                .await?;
            let snapshot_id = reply
                .get("snapshot")
                .and_then(|snapshot| snapshot.get("id"))
                .and_then(Value::as_str)
                .filter(|id| validate_sandbox_vm_ref(id).is_ok())
                .ok_or_else(|| {
                    unavailable(format!(
                        "{what} failed: the driver's reply has no usable snapshot id."
                    ))
                })?;
            Ok(SnapshotInfo {
                snapshot_id: snapshot_id.to_string(),
                name: name.to_string(),
            })
        })
    }

    fn restore<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        snapshot_id: &'a str,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            if !ctx.profile.capabilities.snapshot_restore {
                return Err(unsupported(SandboxKind::CustomCli, "restoring a snapshot"));
            }
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let snapshot_id = validate_sandbox_vm_ref(snapshot_id)?;
            self.vm_call(
                ctx,
                "restore",
                "Restoring the sandbox VM",
                json!({ "vm_id": vm_id, "snapshot_id": snapshot_id }),
                cli_proc::slow_call_timeout(ctx),
            )
            .await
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
            let what = "Exposing a port of the sandbox VM";
            if !ctx.profile.capabilities.expose_port {
                return Err(unsupported(SandboxKind::CustomCli, "exposing a port"));
            }
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let reply = self
                .call(
                    ctx,
                    "expose_port",
                    what,
                    json!({ "vm_id": vm_id, "port": port, "public": public }),
                    cli_proc::slow_call_timeout(ctx),
                    MAX_REPLY_BYTES,
                )
                .await?;
            let url = reply
                .get("url")
                .and_then(Value::as_str)
                .and_then(web_url)
                .ok_or_else(|| {
                    unavailable(format!(
                        "{what} failed: the driver's reply has no http or https address."
                    ))
                })?;
            Ok(ExposedPort {
                port,
                url,
                // why: a driver that could only publish the port openly must be able to say so
                public: reply
                    .get("public")
                    .and_then(Value::as_bool)
                    .unwrap_or(public),
            })
        })
    }
}
