//! MicroVM sandboxes: the contract every provider driver implements, the built-in drivers and the manager that owns VM lifecycles.
// why: agents run their provider CLI inside a VM through one small interface, so a new provider is one file and the supervisor never learns provider details

pub mod auth_sync;
pub mod boat;
pub mod boxd;
pub mod custom_cli;
pub mod daytona;
pub mod detect;
pub mod e2b;
pub mod http_util;
pub mod manager;
pub mod polled;
pub mod rackbay;
pub mod secrets;
pub mod sprites;
pub mod sync;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use helmroom_core::sandbox::{SandboxCapabilities, SandboxKind, SandboxProfile, SandboxState};
use helmroom_core::{CaptainError, ErrorCode};
use tokio::sync::{mpsc, watch};
use zeroize::Zeroizing;

pub use manager::{LoginSource, LoginSyncOutcome, SandboxManager, SandboxTurn, TurnStage};
pub use secrets::SecretSealer;

/// What every driver method returns: a boxed future, because the drivers are used as trait objects.
pub type DriverFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, CaptainError>> + Send + 'a>>;

/// Where a driver sends the output of a command while it runs.
pub type ExecSink = mpsc::Sender<ExecEvent>;

/// Tells a running command to stop. Cheap to clone; every clone sees the same signal.
#[derive(Debug, Clone)]
pub struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    #[must_use]
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self { tx: Arc::new(tx) }
    }

    pub fn cancel(&self) {
        self.tx.send_replace(true);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    /// Resolves once `cancel` was called, at once when it already was.
    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        // why: the sender lives in this token, so the wait can only end by seeing the signal
        let _ = rx.wait_for(|cancelled| *cancelled).await;
    }
}

/// The profile a driver acts for, with its credential. The credential never appears in `Debug` output.
#[derive(Clone)]
pub struct DriverContext {
    pub profile: SandboxProfile,
    secret: Option<Arc<Zeroizing<String>>>,
}

impl std::fmt::Debug for DriverContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DriverContext")
            .field("profile", &self.profile.id)
            .field("kind", &self.profile.kind)
            .field("has_secret", &self.secret.is_some())
            .finish()
    }
}

impl DriverContext {
    #[must_use]
    pub fn new(profile: SandboxProfile, secret: Option<String>) -> Self {
        Self {
            profile,
            secret: secret
                .filter(|s| !s.is_empty())
                .map(|s| Arc::new(Zeroizing::new(s))),
        }
    }

    #[must_use]
    pub fn secret(&self) -> Option<&str> {
        self.secret.as_deref().map(|s| s.as_str())
    }

    /// The credential, or an error that names the profile when none is stored.
    pub fn require_secret(&self) -> Result<&str, CaptainError> {
        self.secret().ok_or_else(|| {
            CaptainError::new(
                ErrorCode::InvalidInput,
                format!(
                    "Sandbox profile \"{}\" has no credential.",
                    self.profile.name
                ),
                format!(
                    "Store one on the profile, or start the daemon with {} set.",
                    self.profile.effective_auth_env_var()
                ),
            )
        })
    }

    /// Removes the credential from text a provider sent back, before it reaches a log, an event or an API reply.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        let cleaned = match self.secret() {
            Some(secret) if secret.len() >= 4 => text.replace(secret, "[redacted]"),
            _ => text.to_string(),
        };
        helmroom_core::security::redact_secrets(&cleaned)
    }
}

/// What a new VM should look like. Drivers ignore what their provider cannot set.
#[derive(Debug, Clone, Default)]
pub struct CreateSpec {
    /// Lower-case letters, digits and hyphens, so every provider accepts it.
    pub name: String,
    pub image: Option<String>,
    pub vcpu: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_gib: Option<u64>,
    pub idle_pause_secs: Option<u64>,
    pub ttl_secs: Option<u64>,
    pub network_isolated: bool,
    /// Says which Captain or crewmate the VM belongs to, for providers that store labels.
    pub labels: Vec<(String, String)>,
}

/// What a provider reports about one VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmInfo {
    pub vm_id: String,
    pub name: String,
    pub state: SandboxState,
    pub preview_url: Option<String>,
    pub vcpu: Option<u32>,
    pub memory_mib: Option<u64>,
    pub disk_gib: Option<u64>,
}

impl VmInfo {
    #[must_use]
    pub fn new(vm_id: impl Into<String>, name: impl Into<String>, state: SandboxState) -> Self {
        Self {
            vm_id: vm_id.into(),
            name: name.into(),
            state,
            preview_url: None,
            vcpu: None,
            memory_mib: None,
            disk_gib: None,
        }
    }
}

/// One command to run in a VM.
#[derive(Clone, Default)]
pub struct ExecSpec {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
    /// `None` lets the command run until it ends or is cancelled.
    pub timeout: Option<Duration>,
}

impl std::fmt::Debug for ExecSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // why: the environment carries tokens and the arguments carry the prompt
        f.debug_struct("ExecSpec")
            .field("program", &self.argv.first())
            .field("args", &self.argv.len().saturating_sub(1))
            .field("cwd", &self.cwd)
            .field(
                "env",
                &self.env.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            )
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl ExecSpec {
    #[must_use]
    pub fn new<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            argv: argv.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// A POSIX shell script run as `sh -c <script>`.
    #[must_use]
    pub fn shell(script: impl Into<String>) -> Self {
        Self::new(["sh".to_string(), "-c".to_string(), script.into()])
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<String>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
}

/// A piece of output from a running command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecEvent {
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
}

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecOutcome {
    pub exit_code: i32,
    pub timed_out: bool,
    pub canceled: bool,
}

impl ExecOutcome {
    #[must_use]
    pub const fn exited(exit_code: i32) -> Self {
        Self {
            exit_code,
            timed_out: false,
            canceled: false,
        }
    }

    /// The outcome of a command that was stopped on request.
    #[must_use]
    pub const fn canceled() -> Self {
        Self {
            exit_code: 130,
            timed_out: false,
            canceled: true,
        }
    }

    /// The outcome of a command that ran past its time limit.
    #[must_use]
    pub const fn timed_out() -> Self {
        Self {
            exit_code: 124,
            timed_out: true,
            canceled: false,
        }
    }
}

/// What a driver found when it checked that a profile can reach its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub ok: bool,
    pub detail: String,
    pub version: Option<String>,
    /// Set only by drivers whose abilities depend on what they find, such as `custom_cli`.
    pub capabilities: Option<SandboxCapabilities>,
}

impl ProbeReport {
    #[must_use]
    pub fn ok(detail: impl Into<String>) -> Self {
        Self {
            ok: true,
            detail: detail.into(),
            version: None,
            capabilities: None,
        }
    }

    #[must_use]
    pub fn failed(detail: impl Into<String>) -> Self {
        Self {
            ok: false,
            detail: detail.into(),
            version: None,
            capabilities: None,
        }
    }
}

/// A saved state of a VM that it can be restored to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub snapshot_id: String,
    pub name: String,
}

/// A guest port made reachable from outside the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExposedPort {
    pub port: u16,
    pub url: String,
    pub public: bool,
}

/// The error an optional driver method returns when its provider cannot do the thing.
#[must_use]
pub fn unsupported(kind: SandboxKind, what: &str) -> CaptainError {
    CaptainError::new(
        ErrorCode::InvalidInput,
        format!("{} sandboxes do not support {what}.", kind.display_name()),
        "Pick a sandbox profile whose capabilities include it.",
    )
}

/// One sandbox provider. Lifecycle, command and file methods are required; the rest fail closed unless a driver implements them.
pub trait SandboxDriver: Send + Sync + std::fmt::Debug {
    fn kind(&self) -> SandboxKind;

    /// What this driver can do. `custom_cli` reports its own through `probe` instead.
    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities::for_kind(self.kind())
    }

    /// Checks that the provider can be reached with the profile's credential. A provider that answers "no" is `Ok` with `ok: false`.
    fn probe<'a>(&'a self, ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport>;

    /// Starts a VM. It may still be booting when this returns; `inspect` says when it runs.
    fn create<'a>(
        &'a self,
        ctx: &'a DriverContext,
        spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo>;

    /// Reads a VM's state. A VM the provider no longer knows is `ErrorCode::NotFound`.
    fn inspect<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, VmInfo>;

    /// Runs a command, sending its output to `sink` as it appears, until it ends, runs out of time or `cancel` fires.
    fn exec_stream<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        spec: &'a ExecSpec,
        sink: &'a ExecSink,
        cancel: &'a CancelToken,
    ) -> DriverFuture<'a, ExecOutcome>;

    /// Writes a file in the guest, creating the folders above it.
    fn upload<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        guest_path: &'a str,
        content: &'a [u8],
    ) -> DriverFuture<'a, ()>;

    /// Reads a file from the guest. Fails when it is larger than `max_bytes`.
    fn download<'a>(
        &'a self,
        ctx: &'a DriverContext,
        vm_id: &'a str,
        guest_path: &'a str,
        max_bytes: u64,
    ) -> DriverFuture<'a, Vec<u8>>;

    /// Stops and removes a VM. Removing one that is already gone succeeds.
    fn destroy<'a>(&'a self, ctx: &'a DriverContext, vm_id: &'a str) -> DriverFuture<'a, ()>;

    fn pause<'a>(&'a self, _ctx: &'a DriverContext, _vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        let kind = self.kind();
        Box::pin(async move { Err(unsupported(kind, "pause")) })
    }

    fn resume<'a>(&'a self, _ctx: &'a DriverContext, _vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        let kind = self.kind();
        Box::pin(async move { Err(unsupported(kind, "resume")) })
    }

    /// Starts a copy of a VM. `spec.name` names the copy.
    fn fork<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        let kind = self.kind();
        Box::pin(async move { Err(unsupported(kind, "fork")) })
    }

    fn snapshot<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _name: &'a str,
    ) -> DriverFuture<'a, SnapshotInfo> {
        let kind = self.kind();
        Box::pin(async move { Err(unsupported(kind, "snapshots")) })
    }

    fn restore<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _snapshot_id: &'a str,
    ) -> DriverFuture<'a, VmInfo> {
        let kind = self.kind();
        Box::pin(async move { Err(unsupported(kind, "restoring a snapshot")) })
    }

    fn expose_port<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _port: u16,
        _public: bool,
    ) -> DriverFuture<'a, ExposedPort> {
        let kind = self.kind();
        Box::pin(async move { Err(unsupported(kind, "exposing a port")) })
    }
}

/// The whole output of a command that was run to completion.
#[derive(Debug, Clone)]
pub struct CollectedExec {
    pub outcome: ExecOutcome,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// True when output beyond the limit was dropped.
    pub truncated: bool,
}

impl CollectedExec {
    #[must_use]
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    #[must_use]
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Runs a command and keeps at most `max_bytes` of each output stream.
pub async fn exec_collect(
    driver: &dyn SandboxDriver,
    ctx: &DriverContext,
    vm_id: &str,
    spec: &ExecSpec,
    cancel: &CancelToken,
    max_bytes: usize,
) -> Result<CollectedExec, CaptainError> {
    let (tx, mut rx) = mpsc::channel::<ExecEvent>(64);
    let run = async move {
        // why: the sender must drop when the command ends, or the collector below would wait forever
        driver.exec_stream(ctx, vm_id, spec, &tx, cancel).await
    };
    let collect = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut truncated = false;
        while let Some(event) = rx.recv().await {
            let (buf, bytes) = match event {
                ExecEvent::Stdout(bytes) => (&mut stdout, bytes),
                ExecEvent::Stderr(bytes) => (&mut stderr, bytes),
            };
            let room = max_bytes.saturating_sub(buf.len());
            if bytes.len() > room {
                truncated = true;
            }
            buf.extend_from_slice(&bytes[..bytes.len().min(room)]);
        }
        (stdout, stderr, truncated)
    };
    let (outcome, (stdout, stderr, truncated)) = tokio::join!(run, collect);
    Ok(CollectedExec {
        outcome: outcome?,
        stdout,
        stderr,
        truncated,
    })
}

/// Quotes one word for a POSIX shell.
#[must_use]
pub fn sh_quote(raw: &str) -> String {
    let plain = !raw.is_empty()
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/' | b':' | b'=' | b'@')
        });
    if plain {
        raw.to_string()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

/// Joins words into one POSIX shell command line, quoting each.
#[must_use]
pub fn sh_join(argv: &[String]) -> String {
    argv.iter()
        .map(|arg| sh_quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Shell lines that put a launcher in front of the positional parameters, so the command they hold starts as the leader of a new session.
// why: a session leader also leads a process group, so one signal to that group reaches the command and everything it started. `setsid` is missing on macOS and on some small images, where perl or python does the same; with none of them the command still runs, and stopping it relies on walking its children
pub const LEAD_SESSION_SH: &str = "if command -v setsid >/dev/null 2>&1; then set -- setsid \"$@\"\nelif command -v perl >/dev/null 2>&1; then set -- perl -e 'eval { require POSIX; POSIX::setsid() }; exec { $ARGV[0] } @ARGV; exit 127' \"$@\"\nelif command -v python3 >/dev/null 2>&1; then set -- python3 -c 'import os, sys\ntry:\n    os.setsid()\nexcept OSError:\n    pass\nos.execvp(sys.argv[1], sys.argv[1:])' \"$@\"\nfi\n";

/// Shell lines that stop the process whose id is in `$p`, its process group, and every process it started.
// why: the children are collected before the first signal, while their parents are still there to find them through, and at most 32 generations deep so a command that keeps forking cannot keep the walk going. The group is addressed as `-PID` with no `--` before it, because the `kill` built into dash, the `sh` of Debian and Ubuntu images, rejects `--`
pub const STOP_TREE_SH: &str = "all=$p; q=$p; j=0\nif command -v pgrep >/dev/null 2>&1; then\n  while [ -n \"$q\" ] && [ \"$j\" -lt 32 ]; do\n    n=; for x in $q; do n=\"$n $(pgrep -P \"$x\" 2>/dev/null)\"; done\n    q=$(echo $n); all=\"$all $q\"; j=$((j+1))\n  done\nfi\nkill -TERM \"-$p\" 2>/dev/null\nkill -TERM $all 2>/dev/null\ni=0; while [ \"$i\" -lt 2 ] && kill -0 \"$p\" 2>/dev/null; do sleep 1; i=$((i+1)); done\nkill -KILL \"-$p\" 2>/dev/null\nkill -KILL $all 2>/dev/null\n";

/// True for a name a shell accepts as an environment variable.
#[must_use]
pub fn is_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Turns a command into one shell line for providers that take a command string instead of an argument list.
/// With `inline_env` the variables are exported in the line itself, for providers that have no field for them.
pub fn shell_line(spec: &ExecSpec, inline_env: bool) -> Result<String, CaptainError> {
    if spec.argv.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "A sandbox command needs a program to run.",
            "Pass at least one argument.",
        ));
    }
    let mut line = String::new();
    if inline_env {
        for (key, value) in &spec.env {
            if !is_env_name(key) {
                return Err(CaptainError::new(
                    ErrorCode::InvalidInput,
                    "A sandbox environment variable has a name a shell would not accept.",
                    "Use letters, digits and underscores, not starting with a digit.",
                ));
            }
            line.push_str(&format!("export {key}={}; ", sh_quote(value)));
        }
    }
    if let Some(cwd) = spec.cwd.as_deref().filter(|c| !c.is_empty()) {
        line.push_str(&format!("cd {} && ", sh_quote(cwd)));
    }
    line.push_str(&sh_join(&spec.argv));
    Ok(line)
}

/// A driver that only says its provider is not built in yet. Used by tests that need a driver object without a provider.
#[derive(Debug, Clone, Copy)]
pub struct UnavailableDriver(pub SandboxKind);

impl UnavailableDriver {
    fn fail<T: Send + 'static>(self) -> DriverFuture<'static, T> {
        let kind = self.0;
        Box::pin(async move {
            Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!("{} sandboxes are not available here.", kind.display_name()),
                "Pick another sandbox profile.",
            ))
        })
    }
}

impl SandboxDriver for UnavailableDriver {
    fn kind(&self) -> SandboxKind {
        self.0
    }

    fn capabilities(&self) -> SandboxCapabilities {
        SandboxCapabilities::NONE
    }

    fn probe<'a>(&'a self, _ctx: &'a DriverContext) -> DriverFuture<'a, ProbeReport> {
        self.fail()
    }

    fn create<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _spec: &'a CreateSpec,
    ) -> DriverFuture<'a, VmInfo> {
        self.fail()
    }

    fn inspect<'a>(&'a self, _ctx: &'a DriverContext, _vm_id: &'a str) -> DriverFuture<'a, VmInfo> {
        self.fail()
    }

    fn exec_stream<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _spec: &'a ExecSpec,
        _sink: &'a ExecSink,
        _cancel: &'a CancelToken,
    ) -> DriverFuture<'a, ExecOutcome> {
        self.fail()
    }

    fn upload<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _guest_path: &'a str,
        _content: &'a [u8],
    ) -> DriverFuture<'a, ()> {
        self.fail()
    }

    fn download<'a>(
        &'a self,
        _ctx: &'a DriverContext,
        _vm_id: &'a str,
        _guest_path: &'a str,
        _max_bytes: u64,
    ) -> DriverFuture<'a, Vec<u8>> {
        self.fail()
    }

    fn destroy<'a>(&'a self, _ctx: &'a DriverContext, _vm_id: &'a str) -> DriverFuture<'a, ()> {
        self.fail()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_are_quoted_so_no_argument_becomes_syntax() {
        assert_eq!(sh_quote("plain-word_1.txt"), "plain-word_1.txt");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's; rm -rf /"), "'it'\\''s; rm -rf /'");
        assert_eq!(sh_quote("$(id)"), "'$(id)'");
        let spec = ExecSpec {
            argv: vec!["echo".into(), "a;b".into(), "`id`".into()],
            cwd: Some("/work space".into()),
            env: vec![("TOKEN".into(), "x y".into())],
            timeout: None,
        };
        assert_eq!(
            shell_line(&spec, true).ok().as_deref(),
            Some("export TOKEN='x y'; cd '/work space' && echo 'a;b' '`id`'")
        );
        assert_eq!(
            shell_line(&spec, false).ok().as_deref(),
            Some("cd '/work space' && echo 'a;b' '`id`'")
        );
        let bad = ExecSpec {
            env: vec![("A B".into(), "1".into())],
            ..ExecSpec::new(["true"])
        };
        assert!(shell_line(&bad, true).is_err());
        assert!(shell_line(&ExecSpec::default(), false).is_err());
    }

    #[test]
    fn exec_spec_debug_output_holds_no_values() {
        let spec = ExecSpec {
            argv: vec!["claude".into(), "the secret prompt".into()],
            cwd: None,
            env: vec![("HELMROOM_TOKEN".into(), "hr_tok_secret".into())],
            timeout: None,
        };
        let shown = format!("{spec:?}");
        assert!(shown.contains("HELMROOM_TOKEN"));
        assert!(!shown.contains("hr_tok_secret"));
        assert!(!shown.contains("the secret prompt"));
    }

    #[test]
    fn driver_context_hides_and_redacts_its_secret() {
        let profile: SandboxProfile = match serde_json::from_value(serde_json::json!({
            "id": "sbx-0123456789abcdef0123456789abcdef",
            "workspace_id": "default",
            "name": "Rack",
            "kind": "rackbay",
            "has_secret": true,
            "endpoint_url": "http://127.0.0.1:7610",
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
            "capabilities": SandboxCapabilities::for_kind(SandboxKind::Rackbay),
            "last_probe_ok": null,
            "last_probe_detail": "",
            "last_probed_at": null,
            "created_at": 1,
            "updated_at": 1
        })) {
            Ok(profile) => profile,
            Err(err) => panic!("profile fixture: {err}"),
        };
        let ctx = DriverContext::new(profile, Some("rb_tok_supersecret".into()));
        assert!(!format!("{ctx:?}").contains("rb_tok_supersecret"));
        assert_eq!(
            ctx.redact("denied for rb_tok_supersecret"),
            "denied for [redacted]"
        );
        assert_eq!(ctx.secret(), Some("rb_tok_supersecret"));
    }

    #[tokio::test]
    async fn a_cancel_token_wakes_waiters_and_stays_cancelled() {
        let token = CancelToken::new();
        assert!(!token.is_cancelled());
        let waiter = {
            let token = token.clone();
            tokio::spawn(async move { token.cancelled().await })
        };
        token.cancel();
        assert!(waiter.await.is_ok());
        assert!(token.is_cancelled());
        token.cancelled().await;
    }
}
