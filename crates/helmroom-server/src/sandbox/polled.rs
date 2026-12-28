//! Runs a long command through a provider that can only run short ones and return their output at the end.
// why: an agent turn runs for many minutes and must stream, but several providers cap a command at ten minutes and answer only when it ends; starting the command in the background inside the guest and reading its output files in small steps gives streaming, no time limit and a way to stop it

use std::time::{Duration, Instant};

use base64::Engine as _;
use helmroom_core::{CaptainError, ErrorCode};

use super::{
    CancelToken, DriverFuture, ExecEvent, ExecOutcome, ExecSink, ExecSpec, LEAD_SESSION_SH,
    STOP_TREE_SH, sh_join, sh_quote,
};

/// The complete result of one short command.
#[derive(Debug, Clone, Default)]
pub struct ShortOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// A provider's way to run `sh -c <script>` to completion and hand back its output.
pub trait ShortExec: Send + Sync {
    fn run<'a>(
        &'a self,
        script: &'a str,
        env: &'a [(String, String)],
        timeout_secs: u64,
    ) -> DriverFuture<'a, ShortOutput>;
}

/// How the polling loop behaves.
#[derive(Debug, Clone, Copy)]
pub struct PolledOptions {
    /// The most bytes of each output stream read in one step. Keep it under what the provider returns from one command, after base64.
    pub chunk_bytes: usize,
    pub min_interval: Duration,
    pub max_interval: Duration,
}

impl Default for PolledOptions {
    fn default() -> Self {
        Self {
            chunk_bytes: 256 * 1024,
            min_interval: Duration::from_millis(250),
            max_interval: Duration::from_millis(1_500),
        }
    }
}

const STEP_TIMEOUT_SECS: u64 = 30;
const MAX_FAILED_STEPS: u32 = 8;

fn provider_error(message: impl Into<String>) -> CaptainError {
    CaptainError::new(
        ErrorCode::ProviderUnavailable,
        message,
        "Check that the VM is running and has a POSIX shell with base64, then try again.",
    )
}

fn run_dir() -> Result<String, CaptainError> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|err| {
        CaptainError::new(
            ErrorCode::Internal,
            format!("The operating system gave no random bytes: {err}"),
            "Try again.",
        )
    })?;
    Ok(format!("/tmp/.helmroom-run-{}", hex::encode(nonce)))
}

fn launch_script(dir: &str, spec: &ExecSpec) -> String {
    let cd = spec
        .cwd
        .as_deref()
        .filter(|cwd| !cwd.is_empty())
        // why: the run folder is removed again when the working folder is missing, so a refused command leaves nothing behind in the guest
        .map(|cwd| format!("cd {} || {{ rm -rf \"$d\"; exit 96; }}\n", sh_quote(cwd)))
        .unwrap_or_default();
    // why: the inner shell leads its own session where the guest can start one, so one signal to its group stops the command and everything it started
    format!(
        "d={dir}\numask 077\nmkdir -p \"$d\" || exit 97\n{cd}set -- sh -c 'echo $$ > \"$0/pid\"; \"$@\" > \"$0/out\" 2> \"$0/err\" < /dev/null; echo $? > \"$0/exit.tmp\"; mv \"$0/exit.tmp\" \"$0/exit\"' \"$d\" {argv}\n{LEAD_SESSION_SH}command -v nohup >/dev/null 2>&1 && set -- nohup \"$@\"\n\"$@\" > /dev/null 2>&1 &\necho launched\n",
        argv = sh_join(&spec.argv),
    )
}

fn poll_script(dir: &str, out_offset: u64, err_offset: u64, chunk: usize) -> String {
    // why: the exit file is read before the output, so once it exists everything the command wrote is already in the files
    format!(
        "d={dir}\n[ -d \"$d\" ] || {{ echo; echo; echo x=gone; exit 0; }}\nx=running; [ -f \"$d/exit\" ] && x=$(cat \"$d/exit\")\ntail -c +{out_from} \"$d/out\" 2>/dev/null | head -c {chunk} | base64 | tr -d '\\n'; echo\ntail -c +{err_from} \"$d/err\" 2>/dev/null | head -c {chunk} | base64 | tr -d '\\n'; echo\necho \"x=$x\"\n",
        out_from = out_offset.saturating_add(1),
        err_from = err_offset.saturating_add(1),
    )
}

fn kill_script(dir: &str) -> String {
    format!(
        "d={dir}\np=$(cat \"$d/pid\" 2>/dev/null)\nif [ -n \"$p\" ]; then\n{STOP_TREE_SH}fi\nrm -rf \"$d\"\necho stopped\n"
    )
}

fn cleanup_script(dir: &str) -> String {
    format!("rm -rf {dir}\n")
}

#[derive(Debug)]
struct PollStep {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// `None` while the command runs.
    exit_code: Option<i32>,
}

fn parse_poll(output: &ShortOutput) -> Result<PollStep, CaptainError> {
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().map(str::trim);
    let (Some(out_b64), Some(err_b64), Some(status)) = (lines.next(), lines.next(), lines.next())
    else {
        return Err(provider_error(
            "The sandbox answered a progress check with something unexpected.",
        ));
    };
    let decode = |raw: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(raw)
            .map_err(|_| provider_error("The sandbox sent output that is not valid base64."))
    };
    let exit_code = match status.strip_prefix("x=") {
        Some("running") => None,
        Some("gone") => {
            return Err(provider_error(
                "The command's files vanished from the sandbox. The VM may have been restarted.",
            ));
        }
        // why: an exit file that holds no number still means the command ended
        Some(code) => Some(code.trim().parse::<i32>().unwrap_or(1)),
        None => {
            return Err(provider_error(
                "The sandbox answered a progress check with something unexpected.",
            ));
        }
    };
    Ok(PollStep {
        stdout: decode(out_b64)?,
        stderr: decode(err_b64)?,
        exit_code,
    })
}

async fn stop(short: &dyn ShortExec, dir: &str) {
    // why: stopping is best effort; a VM that no longer answers has nothing left to stop
    let _ = short.run(&kill_script(dir), &[], STEP_TIMEOUT_SECS).await;
}

/// Runs `spec` in the background of the guest and streams its output to `sink` until it ends, is cancelled or times out.
pub async fn run_polled(
    short: &dyn ShortExec,
    spec: &ExecSpec,
    sink: &ExecSink,
    cancel: &CancelToken,
    options: PolledOptions,
) -> Result<ExecOutcome, CaptainError> {
    if spec.argv.is_empty() {
        return Err(CaptainError::new(
            ErrorCode::InvalidInput,
            "A sandbox command needs a program to run.",
            "Pass at least one argument.",
        ));
    }
    let dir = run_dir()?;
    let launched = short
        .run(&launch_script(&dir, spec), &spec.env, STEP_TIMEOUT_SECS)
        .await?;
    match launched.exit_code {
        0 if String::from_utf8_lossy(&launched.stdout).contains("launched") => {}
        96 => {
            return Err(CaptainError::new(
                ErrorCode::InvalidInput,
                "The sandbox has no such working directory.",
                "Check the workspace directory configured on the sandbox profile.",
            ));
        }
        code => {
            return Err(provider_error(format!(
                "The sandbox could not start the command (exit code {code})."
            )));
        }
    }

    let chunk = options.chunk_bytes.max(1024);
    let started = Instant::now();
    let mut out_offset = 0u64;
    let mut err_offset = 0u64;
    let mut interval = options.min_interval;
    let mut failed_steps = 0u32;
    loop {
        if cancel.is_cancelled() {
            stop(short, &dir).await;
            return Ok(ExecOutcome::canceled());
        }
        if spec.timeout.is_some_and(|limit| started.elapsed() >= limit) {
            stop(short, &dir).await;
            return Ok(ExecOutcome::timed_out());
        }
        let script = poll_script(&dir, out_offset, err_offset, chunk);
        let step = match short.run(&script, &[], STEP_TIMEOUT_SECS).await {
            Ok(output) if output.exit_code == 0 => parse_poll(&output),
            Ok(output) => Err(provider_error(format!(
                "A progress check in the sandbox failed (exit code {}).",
                output.exit_code
            ))),
            Err(err) => Err(err),
        };
        let step = match step {
            Ok(step) => {
                failed_steps = 0;
                step
            }
            Err(err) => {
                failed_steps += 1;
                // why: one dropped connection must not end a turn that is still running fine inside the VM
                if failed_steps >= MAX_FAILED_STEPS {
                    stop(short, &dir).await;
                    return Err(err);
                }
                tokio::select! {
                    () = tokio::time::sleep(options.max_interval) => {}
                    () = cancel.cancelled() => {}
                }
                continue;
            }
        };
        let got_out = step.stdout.len();
        let got_err = step.stderr.len();
        out_offset = out_offset.saturating_add(got_out as u64);
        err_offset = err_offset.saturating_add(got_err as u64);
        let mut receiver_gone = false;
        if got_out > 0 {
            receiver_gone |= sink.send(ExecEvent::Stdout(step.stdout)).await.is_err();
        }
        if got_err > 0 {
            receiver_gone |= sink.send(ExecEvent::Stderr(step.stderr)).await.is_err();
        }
        if receiver_gone {
            // why: nobody reads the output any more, so the command is stopped like a cancelled one
            stop(short, &dir).await;
            return Ok(ExecOutcome::canceled());
        }
        if let Some(code) = step.exit_code {
            if got_out == 0 && got_err == 0 {
                let _ = short
                    .run(&cleanup_script(&dir), &[], STEP_TIMEOUT_SECS)
                    .await;
                return Ok(ExecOutcome::exited(code));
            }
            continue;
        }
        if got_out >= chunk || got_err >= chunk {
            continue;
        }
        interval = if got_out > 0 || got_err > 0 {
            options.min_interval
        } else {
            (interval + interval / 2).min(options.max_interval)
        };
        tokio::select! {
            () = tokio::time::sleep(interval) => {}
            () = cancel.cancelled() => {}
        }
    }
}

// why: two attributes and not `cfg(all(test, unix))`, because clippy only treats a module under a plain `cfg(test)` as test code, where helpers may stop at a broken fixture with `expect`
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    /// Runs the scripts on this machine, the way a guest would.
    struct LocalShell;

    impl ShortExec for LocalShell {
        fn run<'a>(
            &'a self,
            script: &'a str,
            env: &'a [(String, String)],
            _timeout_secs: u64,
        ) -> DriverFuture<'a, ShortOutput> {
            Box::pin(async move {
                let mut cmd = tokio::process::Command::new("sh");
                cmd.arg("-c").arg(script);
                for (key, value) in env {
                    cmd.env(key, value);
                }
                let output = cmd
                    .output()
                    .await
                    .map_err(|err| provider_error(err.to_string()))?;
                Ok(ShortOutput {
                    exit_code: output.status.code().unwrap_or(1),
                    stdout: output.stdout,
                    stderr: output.stderr,
                })
            })
        }
    }

    fn fast() -> PolledOptions {
        PolledOptions {
            chunk_bytes: 4096,
            min_interval: Duration::from_millis(20),
            max_interval: Duration::from_millis(60),
        }
    }

    async fn collect(mut rx: mpsc::Receiver<ExecEvent>) -> (Vec<u8>, Vec<u8>) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        while let Some(event) = rx.recv().await {
            match event {
                ExecEvent::Stdout(bytes) => out.extend(bytes),
                ExecEvent::Stderr(bytes) => err.extend(bytes),
            }
        }
        (out, err)
    }

    #[tokio::test]
    async fn output_is_streamed_whole_and_the_exit_code_comes_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (tx, rx) = mpsc::channel(16);
        let reader = tokio::spawn(collect(rx));
        let mut spec = ExecSpec::shell(
            "i=0; while [ $i -lt 400 ]; do echo \"line $i $GREETING\"; i=$((i+1)); done; echo oops >&2; pwd -P; exit 7",
        )
        .with_cwd(dir.path().display().to_string());
        spec.env = vec![("GREETING".into(), "it's \"quoted\"".into())];
        let outcome = run_polled(&LocalShell, &spec, &tx, &CancelToken::new(), fast())
            .await
            .expect("run");
        drop(tx);
        let (out, err) = reader.await.expect("reader");
        assert_eq!(outcome, ExecOutcome::exited(7));
        let text = String::from_utf8(out).expect("utf8");
        assert_eq!(
            text.lines().count(),
            401,
            "more than one chunk arrives complete"
        );
        assert!(text.starts_with("line 0 it's \"quoted\"\n"));
        assert!(text.contains("line 399 it's \"quoted\"\n"));
        // why: `pwd -P`, because a temp folder is reached through a link on macOS and a plain `pwd` would print the link
        let real = std::fs::canonicalize(dir.path()).expect("canonical");
        assert!(text.trim_end().ends_with(&real.display().to_string()));
        assert_eq!(String::from_utf8_lossy(&err), "oops\n");
    }

    /// Where this machine keeps a program, if it has it.
    fn find_tool(name: &str) -> Option<std::path::PathBuf> {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|folder| folder.join(name))
            .find(|candidate| candidate.is_file())
    }

    /// A folder to use as the whole `PATH` of a guest that has only the named programs.
    fn guest_with_only(tools: &[&str]) -> tempfile::TempDir {
        let bin = tempfile::tempdir().expect("tools");
        for name in tools {
            let real = find_tool(name).unwrap_or_else(|| panic!("this machine has no {name}"));
            std::os::unix::fs::symlink(real, bin.path().join(name)).expect("link");
        }
        bin
    }

    /// What every guest in these tests has, apart from a way to start a session.
    const BASE_TOOLS: [&str; 9] = [
        "sh", "mkdir", "rm", "mv", "nohup", "sleep", "touch", "ps", "tr",
    ];

    /// Starts a command that works in the foreground and in the background, cancels it, and checks that nothing of it is left. Returns `led` when the command ran in a session of its own and `plain` when it did not.
    async fn cancel_a_busy_command(guest_path: Option<&std::path::Path>) -> String {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("still-running");
        let background_marker = dir.path().join("background-still-running");
        let (tx, rx) = mpsc::channel(16);
        let reader = tokio::spawn(collect(rx));
        // why: the background part is a grandchild, which a signal to the command alone does not reach
        let mut spec = ExecSpec::shell(format!(
            "[ \"$(ps -o pgid= -p $$ | tr -d ' ')\" = \"$PPID\" ] && echo led || echo plain; (sleep 2; touch {}) & sleep 2; touch {}; sleep 30",
            sh_quote(&background_marker.display().to_string()),
            sh_quote(&marker.display().to_string())
        ));
        if let Some(path) = guest_path {
            spec.env = vec![("PATH".into(), path.display().to_string())];
        }
        let cancel = CancelToken::new();
        let stopper = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(700)).await;
                cancel.cancel();
            })
        };
        let begun = Instant::now();
        let outcome = run_polled(&LocalShell, &spec, &tx, &cancel, fast())
            .await
            .expect("run");
        drop(tx);
        stopper.await.expect("stopper");
        let (out, _) = reader.await.expect("reader");
        assert!(outcome.canceled);
        assert!(begun.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(2_300)).await;
        assert!(
            !marker.exists(),
            "the command was killed, not left running in the guest"
        );
        assert!(
            !background_marker.exists(),
            "what the command started in the background was killed with it"
        );
        String::from_utf8_lossy(&out).trim().to_string()
    }

    #[tokio::test]
    async fn cancelling_stops_the_command_inside_the_guest() {
        // why: Linux has `setsid`; macOS does not and takes the perl way, so both lead a session
        assert_eq!(cancel_a_busy_command(None).await, "led");
    }

    #[tokio::test]
    async fn a_guest_without_setsid_starts_the_session_through_perl_or_python() {
        // why: python is only tried on Linux, where `python3` is a real interpreter and not a stub that may ask to install developer tools
        let stand_ins: &[&str] = if cfg!(target_os = "linux") {
            &["perl", "python3"]
        } else {
            &["perl"]
        };
        for stand_in in stand_ins {
            if find_tool(stand_in).is_none() {
                continue;
            }
            let mut tools = BASE_TOOLS.to_vec();
            tools.push(stand_in);
            let guest = guest_with_only(&tools);
            assert_eq!(
                cancel_a_busy_command(Some(guest.path())).await,
                "led",
                "{stand_in}"
            );
        }
    }

    #[tokio::test]
    async fn a_guest_that_cannot_start_a_session_has_the_whole_process_tree_stopped() {
        // why: the stop script finds the children with `pgrep`, which a machine without procps does not have
        if find_tool("pgrep").is_none() {
            return;
        }
        let guest = guest_with_only(&BASE_TOOLS);
        assert_eq!(cancel_a_busy_command(Some(guest.path())).await, "plain");
    }

    #[tokio::test]
    async fn a_command_past_its_time_limit_is_stopped() {
        let (tx, rx) = mpsc::channel(16);
        let reader = tokio::spawn(collect(rx));
        let spec = ExecSpec::shell("echo begin; sleep 30").with_timeout(Duration::from_millis(250));
        let outcome = run_polled(&LocalShell, &spec, &tx, &CancelToken::new(), fast())
            .await
            .expect("run");
        drop(tx);
        let _ = reader.await;
        assert!(outcome.timed_out);
        assert_eq!(outcome.exit_code, 124);
    }

    #[tokio::test]
    async fn a_missing_working_directory_is_reported_and_nothing_runs() {
        let (tx, _rx) = mpsc::channel(16);
        let spec = ExecSpec::shell("echo never").with_cwd("/no/such/helmroom/dir");
        let err = run_polled(&LocalShell, &spec, &tx, &CancelToken::new(), fast())
            .await
            .expect_err("must fail");
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}
