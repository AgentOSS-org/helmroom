//! Driver for boxd cloud machines, through the `boxd` command-line program on the Helmroom host.
// why: boxd publishes a CLI rather than an HTTP API, so the driver runs it with explicit arguments and no shell; the token travels in the environment and guest commands travel on stdin, so neither shows in a process listing

use std::time::Duration;

use helmroom_core::sandbox::{
    SandboxKind, SandboxState, validate_guest_path, validate_sandbox_auth_env_var,
    validate_sandbox_cli_command, validate_sandbox_endpoint_url, validate_sandbox_vm_ref,
};
use helmroom_core::{CaptainError, ErrorCode};
use serde::Deserialize;
use serde_json::Value;

use super::custom_cli::cli_proc::{
    self, Captured, CliCommand, CliEnd, Flow, OutputHandler, run_captured, run_cli,
};
use super::{
    CancelToken, CreateSpec, DriverContext, DriverFuture, ExecEvent, ExecOutcome, ExecSink,
    ExecSpec, ExposedPort, ProbeReport, SandboxDriver, SnapshotInfo, VmInfo, is_env_name, sh_join,
    sh_quote,
};

const DEFAULT_PROGRAM: &str = "boxd";
/// The largest JSON reply read from one boxd command.
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
/// How much longer than the caller's limit boxd itself is told to let a command run.
// why: Helmroom stops a command at its limit; this only bounds one left behind by a daemon that died meanwhile
const REMOTE_TIMEOUT_SLACK_SECS: u64 = 30;
/// How long stopping a guest command after a cancel may take.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize)]
struct MachineJson {
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    boot: Value,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    vcpu: Option<u32>,
    #[serde(default)]
    memory_bytes: Option<u64>,
}

fn invalid(message: impl Into<String>, hint: impl Into<String>) -> CaptainError {
    CaptainError::new(ErrorCode::InvalidInput, message, hint)
}

fn unavailable(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "Check that the boxd CLI on the Helmroom host is current and signed in, then try again.",
    )
}

fn too_large(max_bytes: u64) -> CaptainError {
    invalid(
        format!("The file in the sandbox is larger than {max_bytes} bytes."),
        "Large files stay in the sandbox; copy them out another way.",
    )
}

fn map_status(raw: &str) -> SandboxState {
    match raw.trim().to_ascii_lowercase().as_str() {
        "running" => SandboxState::Running,
        "starting" | "booting" | "creating" | "rebooting" | "resuming" | "waking" => {
            SandboxState::Starting
        }
        "standby" | "paused" | "pausing" | "suspending" => SandboxState::Paused,
        "hibernated" | "hibernating" => SandboxState::Hibernated,
        "stopped" | "stopping" => SandboxState::Stopped,
        "destroying" => SandboxState::Destroying,
        "destroyed" => SandboxState::Destroyed,
        _ => SandboxState::Failed,
    }
}

/// A machine address boxd reported, kept only when it is a plain web address.
fn web_url(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then_some(url)
}

fn program(ctx: &DriverContext) -> Result<String, CaptainError> {
    let own = validate_sandbox_cli_command(SandboxKind::Boxd, &ctx.profile.cli_command)?;
    Ok(if own.is_empty() {
        DEFAULT_PROGRAM.to_string()
    } else {
        own
    })
}

fn envs(ctx: &DriverContext) -> Result<Vec<(String, String)>, CaptainError> {
    let mut envs = Vec::new();
    // why: without a stored token the CLI falls back to its own sign-in under HOME, which is how a single-user host already works
    if let Some(secret) = ctx.secret() {
        let name = validate_sandbox_auth_env_var(ctx.profile.effective_auth_env_var())?;
        envs.push((name, secret.to_string()));
    }
    if let Some(endpoint) = ctx.profile.effective_endpoint_url() {
        validate_sandbox_endpoint_url(endpoint)?;
        envs.push(("BOXD_API_URL".to_string(), endpoint.trim().to_string()));
    }
    if let Some(region) = ctx.profile.extra_config_str("region") {
        validate_sandbox_vm_ref(&region)?;
        envs.push(("BOXD_REGION".to_string(), region));
    }
    Ok(envs)
}

fn args<const N: usize>(parts: [&str; N]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_string()).collect()
}

/// True when boxd's own words say the machine or file is not there.
fn says_missing(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not found",
        "no such machine",
        "no such file",
        "does not exist",
        "unknown machine",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn failure(ctx: &DriverContext, what: &str, captured: &Captured) -> CaptainError {
    let raw = if captured.stderr.iter().any(|b| !b.is_ascii_whitespace()) {
        &captured.stderr
    } else {
        &captured.stdout
    };
    let said = cli_proc::excerpt(ctx, raw);
    let code = captured
        .exit_code
        .map_or_else(|| "a signal".to_string(), |c| format!("exit code {c}"));
    let message = if said.is_empty() {
        format!("{what} failed: boxd ended with {code}.")
    } else {
        format!("{what} failed: boxd ended with {code}: {said}")
    };
    if says_missing(&said) {
        CaptainError::new(
            ErrorCode::NotFound,
            message,
            "The machine or file no longer exists at boxd.",
        )
    } else {
        unavailable(message)
    }
}

fn nonce() -> Result<String, CaptainError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    Ok(hex::encode(bytes))
}

/// The script a guest shell reads from stdin to run one command.
// why: the command starts in its own session where `setsid` exists and records its pid, so a cancel can stop it and everything it started even when the connection that carried it is already gone
fn exec_script(pid_file: &str, spec: &ExecSpec) -> Result<String, CaptainError> {
    if spec.argv.is_empty() {
        return Err(invalid(
            "A sandbox command needs a program to run.",
            "Pass at least one argument.",
        ));
    }
    let mut script = format!("f={pid_file}\n");
    for (key, value) in &spec.env {
        if !is_env_name(key) {
            return Err(invalid(
                "A sandbox environment variable has a name a shell would not accept.",
                "Use letters, digits and underscores, not starting with a digit.",
            ));
        }
        script.push_str(&format!("export {key}={}\n", sh_quote(value)));
    }
    if let Some(cwd) = spec.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
        script.push_str(&format!(
            "cd {} || {{ echo 'helmroom: the working directory does not exist in the sandbox' >&2; exit 96; }}\n",
            sh_quote(cwd)
        ));
    }
    script.push_str(&format!(
        "s=; command -v setsid >/dev/null 2>&1 && s=setsid\n$s sh -c 'echo $$ > \"$0\"; exec \"$@\"' \"$f\" {} </dev/null\nc=$?\nrm -f \"$f\"\nexit $c\n",
        sh_join(&spec.argv)
    ));
    Ok(script)
}

fn stop_script(pid_file: &str) -> String {
    format!(
        "f={pid_file}\np=$(cat \"$f\" 2>/dev/null)\nif [ -n \"$p\" ]; then\n  kill -TERM \"-$p\" 2>/dev/null || kill -TERM \"$p\" 2>/dev/null\n  i=0; while [ \"$i\" -lt 2 ] && kill -0 \"$p\" 2>/dev/null; do sleep 1; i=$((i+1)); done\n  kill -KILL \"-$p\" 2>/dev/null; kill -KILL \"$p\" 2>/dev/null\nfi\nrm -f \"$f\"\n"
    )
}

/// Passes a guest command's raw output on as it arrives.
struct Forward<'a> {
    sink: &'a ExecSink,
}

impl OutputHandler for Forward<'_> {
    async fn stdout(&mut self, bytes: &[u8]) -> Result<Flow, CaptainError> {
        Ok(
            match self.sink.send(ExecEvent::Stdout(bytes.to_vec())).await {
                Ok(()) => Flow::Continue,
                // why: nobody reads the output any more, so the command is stopped like a cancelled one
                Err(_) => Flow::Stop,
            },
        )
    }

    async fn stderr(&mut self, bytes: &[u8]) -> Result<Flow, CaptainError> {
        Ok(
            match self.sink.send(ExecEvent::Stderr(bytes.to_vec())).await {
                Ok(()) => Flow::Continue,
                Err(_) => Flow::Stop,
            },
        )
    }
}

/// Runs the `boxd` CLI, one process per call.
#[derive(Debug, Clone, Default)]
pub struct BoxdDriver;

impl BoxdDriver {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    fn command(
        ctx: &DriverContext,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        timeout: Option<Duration>,
    ) -> Result<CliCommand, CaptainError> {
        Ok(CliCommand {
            program: program(ctx)?,
            args,
            envs: envs(ctx)?,
            stdin,
            timeout,
        })
    }

    /// Runs one boxd command to its end. A non-zero exit is returned, not turned into an error.
    async fn run(
        &self,
        ctx: &DriverContext,
        what: &str,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Result<Captured, CaptainError> {
        let cmd = Self::command(ctx, args, stdin, Some(timeout))?;
        run_captured(what, cmd, MAX_JSON_BYTES, || {
            unavailable(format!(
                "{what} failed: boxd printed more than {MAX_JSON_BYTES} bytes."
            ))
        })
        .await
    }

    async fn run_ok(
        &self,
        ctx: &DriverContext,
        what: &str,
        args: Vec<String>,
        timeout: Duration,
    ) -> Result<Captured, CaptainError> {
        let captured = self.run(ctx, what, args, None, timeout).await?;
        if captured.exit_code == Some(0) {
            Ok(captured)
        } else {
            Err(failure(ctx, what, &captured))
        }
    }

    async fn run_json<T: serde::de::DeserializeOwned>(
        &self,
        ctx: &DriverContext,
        what: &str,
        args: Vec<String>,
        timeout: Duration,
    ) -> Result<T, CaptainError> {
        let captured = self.run_ok(ctx, what, args, timeout).await?;
        serde_json::from_slice(&captured.stdout).map_err(|err| {
            unavailable(format!(
                "{what} failed: boxd did not print the JSON the driver expects ({err})."
            ))
        })
    }

    /// Runs a short script in the guest by sending it to `sh -s` on stdin.
    async fn guest_script(
        &self,
        ctx: &DriverContext,
        what: &str,
        vm_id: &str,
        script: String,
        timeout: Duration,
    ) -> Result<Captured, CaptainError> {
        let args = args(["machine", "exec", vm_id, "--", "sh", "-s"]);
        self.run(ctx, what, args, Some(script.into_bytes()), timeout)
            .await
    }

    async fn machine(
        &self,
        ctx: &DriverContext,
        what: &str,
        vm_id: &str,
    ) -> Result<VmInfo, CaptainError> {
        let machine: MachineJson = self
            .run_json(
                ctx,
                what,
                args(["machine", "get", vm_id, "--json"]),
                cli_proc::call_timeout(ctx),
            )
            .await?;
        Ok(VmInfo {
            vm_id: vm_id.to_string(),
            name: if machine.name.trim().is_empty() {
                vm_id.to_string()
            } else {
                machine.name
            },
            state: map_status(&machine.status),
            preview_url: machine
                .url
                .as_deref()
                .and_then(web_url)
                .map(|url| url.to_string()),
            vcpu: machine.vcpu,
            memory_mib: machine.memory_bytes.map(|bytes| bytes / (1024 * 1024)),
            disk_gib: None,
        })
    }

    /// Reads what `machine new` and `machine fork` print about the machine they made.
    fn created(what: &str, requested: &str, machine: MachineJson) -> Result<VmInfo, CaptainError> {
        let name = if machine.name.trim().is_empty() {
            requested.to_string()
        } else {
            machine.name
        };
        // why: the name is stored and passed back to boxd as an argument later, so one that could not be a safe argument is refused here
        validate_sandbox_vm_ref(&name).map_err(|_| {
            unavailable(format!(
                "{what} failed: boxd returned a machine name with characters that are not allowed."
            ))
        })?;
        Ok(VmInfo {
            vm_id: name.clone(),
            name,
            // why: boxd reports a boot time, or "starting" when the machine was not ready as the command returned
            state: if machine.boot.as_str() == Some("starting") {
                SandboxState::Starting
            } else {
                SandboxState::Running
            },
            preview_url: machine
                .url
                .as_deref()
                .and_then(web_url)
                .map(|url| url.to_string()),
            vcpu: None,
            memory_mib: None,
            disk_gib: None,
        })
    }

    /// The flags `machine new` and `machine fork` share.
    fn lifetime_args(spec: &CreateSpec, out: &mut Vec<String>) {
        if let Some(idle) = spec.idle_pause_secs {
            out.push(format!("--auto-suspend-timeout={idle}"));
        }
        if let Some(ttl) = spec.ttl_secs {
            out.push(format!("--delete-after={ttl}"));
        }
        if spec.network_isolated {
            out.push("--isolated".to_string());
        }
        for (key, value) in &spec.labels {
            // why: boxd refuses the whole command for one label it does not like, and a label is only a convenience
            let key_ok = !key.is_empty()
                && key.len() <= 63
                && !key.starts_with("boxd/")
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._/-".contains(&b))
                && key
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && key
                    .bytes()
                    .next_back()
                    .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            let value_ok = value.len() <= 256 && !value.chars().any(char::is_control);
            if key_ok && value_ok {
                out.push("--label".to_string());
                out.push(format!("{key}={value}"));
            }
        }
    }

    async fn upload_once(
        &self,
        ctx: &DriverContext,
        vm_id: &str,
        guest_path: &str,
        content: &[u8],
    ) -> Result<Captured, CaptainError> {
        let target = format!("{vm_id}:{guest_path}");
        self.run(
            ctx,
            "Writing a file in the boxd machine",
            args(["machine", "cp", "-", &target]),
            Some(content.to_vec()),
            cli_proc::slow_call_timeout(ctx),
        )
        .await
    }

    /// Stops a guest command that was started by `exec_stream`, when the local process that carried it is already gone.
    async fn stop_guest_command(&self, ctx: &DriverContext, vm_id: &str, pid_file: &str) {
        // why: stopping is best effort; a machine that no longer answers has nothing left to stop
        let _ = self
            .guest_script(
                ctx,
                "Stopping a command in the boxd machine",
                vm_id,
                stop_script(pid_file),
                STOP_TIMEOUT,
            )
            .await;
    }
}

impl SandboxDriver for BoxdDriver {
    fn kind(&self) -> SandboxKind {
        SandboxKind::Boxd
    }

    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        Box::pin(async move {
            let what = "Checking the boxd CLI";
            let limit = cli_proc::call_timeout(ctx).min(Duration::from_secs(30));
            let listed = self
                .run_json::<Value>(ctx, what, args(["machine", "list", "--json"]), limit)
                .await;
            let machines = match listed {
                Ok(list) => list.as_array().map_or(0, Vec::len),
                Err(err) => return Ok(ProbeReport::failed(err.message)),
            };
            // why: the version is only for display, so a CLI without the flag still passes the probe
            let version = self
                .run_ok(ctx, what, args(["--version"]), limit)
                .await
                .ok()
                .map(|out| cli_proc::excerpt(ctx, &out.stdout))
                .filter(|line| !line.is_empty());
            Ok(ProbeReport {
                version,
                ..ProbeReport::ok(format!(
                    "The boxd CLI answered; {machines} machine(s) visible."
                ))
            })
        })
    }

    fn create<'a>(
        &'a self,
        ctx: &'a DriverContext,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let what = "Creating a boxd machine";
            let name = validate_sandbox_vm_ref(&spec.name)?;
            let mut argv = args(["machine", "new", name, "--json"]);
            if let Some(vcpu) = spec.vcpu {
                argv.push("--vcpu".to_string());
                argv.push(vcpu.to_string());
            }
            if let Some(memory_mib) = spec.memory_mib {
                argv.push("--memory".to_string());
                argv.push(format!("{}G", memory_mib.div_ceil(1_024).max(1)));
            }
            if let Some(image) = spec.image.as_deref().filter(|image| !image.is_empty()) {
                // why: a boxd image is a snapshot name
                argv.push("--from-snapshot".to_string());
                argv.push(validate_sandbox_vm_ref(image)?.to_string());
            }
            Self::lifetime_args(spec, &mut argv);
            let machine: MachineJson = self
                .run_json(ctx, what, argv, cli_proc::slow_call_timeout(ctx))
                .await?;
            Self::created(what, name, machine)
        })
    }

    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.machine(ctx, "Reading the boxd machine", vm_id).await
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
            let what = "Running a command in the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            if let Some(cwd) = spec.cwd.as_deref() {
                validate_guest_path(cwd)?;
            }
            let pid_file = format!("/tmp/.helmroom-exec-{}.pid", nonce()?);
            let script = exec_script(&pid_file, spec)?;
            let mut argv = args(["machine", "exec", vm_id]);
            if let Some(limit) = spec.timeout {
                argv.push("--timeout".to_string());
                argv.push(
                    limit
                        .as_secs()
                        .saturating_add(REMOTE_TIMEOUT_SLACK_SECS)
                        .to_string(),
                );
            }
            // why: the script, with the environment and the prompt in it, goes to the guest shell on stdin; the arguments a process listing shows are only these fixed words
            argv.extend(args(["--", "sh", "-s"]));
            let cmd = Self::command(ctx, argv, Some(script.into_bytes()), spec.timeout)?;
            let mut forward = Forward { sink };
            match run_cli(what, cmd, Some(cancel), &mut forward).await? {
                CliEnd::Exited(Some(code)) => Ok(ExecOutcome::exited(code)),
                // why: a signal ended the CLI itself, so nothing says how the guest command ended and it may still run
                CliEnd::Exited(None) => {
                    self.stop_guest_command(ctx, vm_id, &pid_file).await;
                    Err(unavailable(format!(
                        "{what} failed: the boxd CLI was stopped by a signal."
                    )))
                }
                CliEnd::TimedOut => {
                    self.stop_guest_command(ctx, vm_id, &pid_file).await;
                    Ok(ExecOutcome::timed_out())
                }
                CliEnd::Cancelled => {
                    self.stop_guest_command(ctx, vm_id, &pid_file).await;
                    Ok(ExecOutcome::canceled())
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
            let what = "Writing a file in the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let first = self.upload_once(ctx, vm_id, guest_path, content).await?;
            if first.exit_code == Some(0) {
                return Ok(());
            }
            // why: `cp` does not create folders, and most uploads land in one that exists, so the folder is only made after a failed copy
            let Some((parent, _)) = guest_path
                .rsplit_once('/')
                .filter(|(dir, _)| !dir.is_empty())
            else {
                return Err(failure(ctx, what, &first));
            };
            let made = self
                .guest_script(
                    ctx,
                    what,
                    vm_id,
                    format!("mkdir -p -- {}\n", sh_quote(parent)),
                    cli_proc::call_timeout(ctx),
                )
                .await?;
            if made.exit_code != Some(0) {
                return Err(failure(ctx, what, &made));
            }
            let second = self.upload_once(ctx, vm_id, guest_path, content).await?;
            if second.exit_code == Some(0) {
                Ok(())
            } else {
                Err(failure(ctx, what, &second))
            }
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
            let what = "Reading a file from the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let guest_path = validate_guest_path(guest_path)?;
            let source = format!("{vm_id}:{guest_path}");
            let cmd = Self::command(
                ctx,
                args(["machine", "cp", &source, "-"]),
                None,
                Some(cli_proc::slow_call_timeout(ctx)),
            )?;
            let limit = usize::try_from(max_bytes).unwrap_or(usize::MAX);
            let captured = run_captured(what, cmd, limit, || too_large(max_bytes)).await?;
            if captured.exit_code == Some(0) {
                Ok(captured.stdout)
            } else {
                // why: on a failed copy stdout holds part of a file, not boxd's words
                Err(failure(
                    ctx,
                    what,
                    &Captured {
                        stdout: Vec::new(),
                        ..captured
                    },
                ))
            }
        })
    }

    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()> {
        Box::pin(async move {
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            match self
                .run_ok(
                    ctx,
                    "Destroying the boxd machine",
                    args(["machine", "remove", vm_id, "-y", "--json"]),
                    cli_proc::slow_call_timeout(ctx),
                )
                .await
            {
                // why: a machine that is already gone is what destroy was asked to achieve
                Err(err) if err.code == ErrorCode::NotFound => Ok(()),
                other => other.map(|_| ()),
            }
        })
    }

    fn pause<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let what = "Pausing the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            self.run_ok(
                ctx,
                what,
                args(["machine", "pause", vm_id, "--json"]),
                cli_proc::slow_call_timeout(ctx),
            )
            .await?;
            self.machine(ctx, what, vm_id).await
        })
    }

    fn resume<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let what = "Resuming the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let now = self.machine(ctx, what, vm_id).await?;
            // why: boxd has one command per kind of sleep, and the caller only knows the machine is not running
            let verb = match now.state {
                SandboxState::Running | SandboxState::Starting => return Ok(now),
                SandboxState::Paused => "resume",
                SandboxState::Hibernated => "wake",
                SandboxState::Stopped => "start",
                SandboxState::Destroying | SandboxState::Destroyed | SandboxState::Failed => {
                    return Err(CaptainError::new(
                        ErrorCode::Conflict,
                        format!(
                            "{what} failed: the machine is {} and cannot be woken.",
                            now.state.as_str()
                        ),
                        "Destroy the sandbox so a new machine is created on the next turn.",
                    ));
                }
            };
            self.run_ok(
                ctx,
                what,
                args(["machine", verb, vm_id, "--json"]),
                cli_proc::slow_call_timeout(ctx),
            )
            .await?;
            self.machine(ctx, what, vm_id).await
        })
    }

    fn fork<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        Box::pin(async move {
            let what = "Forking the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let name = validate_sandbox_vm_ref(&spec.name)?;
            let mut argv = args(["machine", "fork", vm_id, name, "--json"]);
            Self::lifetime_args(spec, &mut argv);
            let machine: MachineJson = self
                .run_json(ctx, what, argv, cli_proc::slow_call_timeout(ctx))
                .await?;
            Self::created(what, name, machine)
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
            // why: a checkpoint is restored in place, which is what restore promises; a boxd snapshot would only start new machines
            self.run_ok(
                ctx,
                "Checkpointing the boxd machine",
                args(["machine", "checkpoint", "save", vm_id, name, "--json"]),
                cli_proc::slow_call_timeout(ctx),
            )
            .await?;
            Ok(SnapshotInfo {
                snapshot_id: name.to_string(),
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
            let what = "Restoring the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            let snapshot_id = validate_sandbox_vm_ref(snapshot_id)?;
            self.run_ok(
                ctx,
                what,
                args([
                    "machine",
                    "checkpoint",
                    "restore",
                    vm_id,
                    snapshot_id,
                    "-y",
                    "--json",
                ]),
                cli_proc::slow_call_timeout(ctx),
            )
            .await?;
            self.machine(ctx, what, vm_id).await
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
            let what = "Exposing a port of the boxd machine";
            let vm_id = validate_sandbox_vm_ref(vm_id)?;
            // why: a boxd proxy is an HTTPS address anyone can open, so it is only made when the caller asked for a public one
            if !public {
                return Err(invalid(
                    "boxd publishes a port at a public HTTPS address; it has no private preview.",
                    "Ask for a public port to accept that, or keep the port unexposed.",
                ));
            }
            let proxy = format!("p{port}");
            let added = self
                .run(
                    ctx,
                    what,
                    args([
                        "machine",
                        "proxy",
                        "add",
                        &proxy,
                        "--vm",
                        vm_id,
                        "--port",
                        &port.to_string(),
                        "--json",
                    ]),
                    None,
                    cli_proc::slow_call_timeout(ctx),
                )
                .await?;
            if added.exit_code != Some(0) {
                let err = failure(ctx, what, &added);
                // why: exposing the same port twice must give the same address, not an error
                if !err.message.to_ascii_lowercase().contains("already exists") {
                    return Err(err);
                }
            }
            let reported = serde_json::from_slice::<Value>(&added.stdout)
                .ok()
                .and_then(|reply| reply.get("url").and_then(Value::as_str).and_then(web_url));
            let url = match reported {
                Some(url) => url,
                None => {
                    // why: a named proxy lives one label below the machine's own address, `<proxy>.<machine>.boxd.sh`
                    let machine = self.machine(ctx, what, vm_id).await?;
                    machine
                        .preview_url
                        .as_deref()
                        .and_then(web_url)
                        .and_then(|base| {
                            let host = base.host_str()?;
                            web_url(&format!("https://{proxy}.{host}"))
                        })
                        .ok_or_else(|| {
                            unavailable(format!(
                                "{what} failed: boxd did not report an address for the machine."
                            ))
                        })?
                }
            };
            Ok(ExposedPort {
                port,
                url: url.to_string(),
                public: true,
            })
        })
    }
}
