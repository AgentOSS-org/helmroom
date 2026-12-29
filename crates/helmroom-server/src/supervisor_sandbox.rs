//! Runs a turn's provider CLI inside a sandbox VM instead of on this machine.
// why: a sandboxed turn writes the same three run files a local one does, so everything that reads a turn (the stream parser, usage, cancel, replies) works unchanged; a turn with no sandbox profile takes the first branch and never touches anything here

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use helmroom_core::auth::Principal;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::SandboxProfile;
use helmroom_core::security::redact_secrets;
use helmroom_core::skills::AttachedSkillRef;
use helmroom_core::types::{MissionId, WorkerId};
use parking_lot::Mutex;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::mpsc;

use super::{
    ArgvLimits, DetachedRunnerHandle, RunStateTarget, create_private_run_file,
    resolve_attached_skills_for_target, run_state_key, spawn_detached_harness,
    spill_oversized_args, with_workdir_args,
};
use crate::sandbox::{CancelToken, ExecEvent, ExecSpec, SandboxManager, SandboxTurn};

/// Exit code a sandboxed turn reports when the sandbox itself failed, as `sysexits.h` names an internal software error.
const EXIT_SANDBOX_FAILED: i32 = 70;
const EXIT_CANCELLED: i32 = 130;
const EXIT_TIMED_OUT: i32 = 124;

/// Tighter than the host limits: the whole command travels to the guest inside one `sh -c` argument, which Linux caps at 128 KiB.
const SANDBOX_ARGV_LIMITS: ArgvLimits = ArgvLimits {
    per_arg: 24 * 1024,
    total: 40 * 1024,
    excerpt: 10 * 1024,
};

/// The only provider credentials that may enter a guest: ones an account supplies as an explicit variable.
// why: folders such as `CLAUDE_CONFIG_DIR` or `CODEX_HOME` point at login state on the host, which never leaves it
const GUEST_CREDENTIAL_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "XAI_API_KEY",
    "OPENCODE_API_KEY",
    "OPENCODE_WORKSPACE_ID",
    "OPENROUTER_API_KEY",
];

/// A turn that runs in a VM, as the rest of the supervisor sees it.
#[derive(Debug)]
pub(super) struct RemoteRun {
    /// Fires to stop the turn: the command in the guest is killed and the turn ends as cancelled.
    pub(super) cancel: CancelToken,
    /// Fires once the turn's files were copied back and its exit code was written.
    pub(super) done: CancelToken,
    pub(super) state_key: String,
    /// Where attached skills live in the guest, so reads of them are recognized in the stream.
    pub(super) guest_skills_dir: String,
}

/// How long the end of a turn waits for the command in the VM to stop and its files to come back.
pub(super) const REMOTE_FINISH_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// How long a stop waits for the command in the VM to be gone before it answers.
pub(super) const REMOTE_STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

type RemoteRuns = Arc<Mutex<HashMap<String, Arc<RemoteRun>>>>;

/// Marks the turn done and forgets it, however the task that ran it ended.
struct DoneGuard {
    remote: Arc<RemoteRun>,
    runs: RemoteRuns,
    run_id: String,
}

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.remote.done.cancel();
        let mut runs = self.runs.lock();
        // why: a retry of the same run registers under the same id, and an older attempt must not remove the newer one
        if runs
            .get(&self.run_id)
            .is_some_and(|current| Arc::ptr_eq(current, &self.remote))
        {
            runs.remove(&self.run_id);
        }
    }
}

/// Stops the command in the VM when the future that waits for it is dropped.
pub(super) struct CancelOnDrop(pub(super) CancelToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

struct PumpJob {
    manager: Arc<SandboxManager>,
    profile: SandboxProfile,
    mission_id: MissionId,
    worker_id: Option<WorkerId>,
    parent_worker_id: Option<WorkerId>,
    skills: Vec<AttachedSkillRef>,
    provider: ProviderPlan,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    host_workdir: PathBuf,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
    exit_path: PathBuf,
    remote: Arc<RemoteRun>,
    runs: RemoteRuns,
    run_id: String,
}

/// Starts a turn: on this machine when the agent has no sandbox profile, otherwise inside its VM.
#[allow(clippy::too_many_arguments)]
pub(super) fn launch_harness(
    state_target: &RunStateTarget<'_>,
    runs_dir: &Path,
    run_id: &str,
    attempt: u32,
    provider: ProviderPlan,
    resolved: &Path,
    args: &[String],
    workdir: &Path,
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
) -> Result<DetachedRunnerHandle, std::io::Error> {
    let local = || {
        spawn_detached_harness(
            runs_dir,
            run_id,
            attempt,
            provider,
            resolved,
            args,
            workdir,
            base_envs,
            account_envs,
        )
    };
    // why: a daemon with no sandbox profile decides here with one atomic load and runs exactly what it ran before
    let Some(manager) = state_target
        .sup
        .sandboxes()
        .filter(|manager| manager.has_profiles())
    else {
        return local();
    };
    let profile = match manager.resolve_for_turn(
        state_target.workspace_id,
        state_target.mission_id,
        state_target.worker_id,
    ) {
        Ok(Some(profile)) => profile,
        Ok(None) => return local(),
        Err(err) => {
            return Err(std::io::Error::other(format!(
                "{} {}",
                err.message, err.hint
            )));
        }
    };
    let (handle, _remote) = spawn_sandboxed(
        state_target,
        Arc::clone(manager),
        profile,
        runs_dir,
        run_id,
        attempt,
        provider,
        args,
        workdir,
        base_envs,
        account_envs,
    )?;
    Ok(handle)
}

/// The sandbox profile a turn of this agent would run in, if any. Errors mean the turn must not run.
pub(super) fn sandbox_profile_for(
    state_target: &RunStateTarget<'_>,
) -> Result<Option<(Arc<SandboxManager>, SandboxProfile)>, std::io::Error> {
    let Some(manager) = state_target
        .sup
        .sandboxes()
        .filter(|manager| manager.has_profiles())
    else {
        return Ok(None);
    };
    match manager.resolve_for_turn(
        state_target.workspace_id,
        state_target.mission_id,
        state_target.worker_id,
    ) {
        Ok(found) => Ok(found.map(|profile| (Arc::clone(manager), profile))),
        Err(err) => Err(std::io::Error::other(format!(
            "{} {}",
            err.message, err.hint
        ))),
    }
}

/// Creates the run files, registers the turn so it can be stopped, and starts the task that runs it in the VM.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_sandboxed(
    state_target: &RunStateTarget<'_>,
    manager: Arc<SandboxManager>,
    profile: SandboxProfile,
    runs_dir: &Path,
    run_id: &str,
    attempt: u32,
    provider: ProviderPlan,
    args: &[String],
    workdir: &Path,
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
) -> Result<(DetachedRunnerHandle, Arc<RemoteRun>), std::io::Error> {
    // why: an oversized prompt is moved to a file in the workspace before the workspace is copied into the guest, so the agent finds it there
    let effective_args = spill_oversized_args(
        with_workdir_args(provider, args, workdir),
        workdir,
        SANDBOX_ARGV_LIMITS,
    )?;
    std::fs::create_dir_all(runs_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(runs_dir, std::fs::Permissions::from_mode(0o700));
    }
    let stdout_path = runs_dir.join(format!("{run_id}-{attempt}.jsonl"));
    let stderr_path = runs_dir.join(format!("{run_id}-{attempt}.err"));
    let exit_path = runs_dir.join(format!("{run_id}-{attempt}.exit"));
    let _ = std::fs::remove_file(&exit_path);
    let _ = std::fs::remove_file(format!("{}.tmp", exit_path.display()));
    drop(create_private_run_file(&stdout_path)?);
    drop(create_private_run_file(&stderr_path)?);

    let sup = state_target.sup;
    let sys = Principal::operator(state_target.workspace_id.clone(), "system:supervisor");
    let parent_worker_id = state_target
        .worker_id
        .and_then(|wid| sup.store.get_worker(&sys, wid).ok())
        .and_then(|worker| worker.parent_worker_id);
    let remote = Arc::new(RemoteRun {
        cancel: CancelToken::new(),
        done: CancelToken::new(),
        state_key: run_state_key(state_target.mission_id, state_target.worker_id),
        guest_skills_dir: format!("{}/skills", profile.guest_state_dir()),
    });
    sup.sandbox_runs
        .lock()
        .insert(run_id.to_string(), Arc::clone(&remote));
    let job = PumpJob {
        envs: guest_envs(&profile, provider, base_envs, account_envs),
        manager,
        profile,
        mission_id: state_target.mission_id.clone(),
        worker_id: state_target.worker_id.cloned(),
        parent_worker_id,
        skills: resolve_attached_skills_for_target(state_target),
        provider,
        args: effective_args,
        host_workdir: workdir.to_path_buf(),
        stdout_path: stdout_path.clone(),
        stderr_path: stderr_path.clone(),
        exit_path: exit_path.clone(),
        remote: Arc::clone(&remote),
        runs: Arc::clone(&sup.sandbox_runs),
        run_id: run_id.to_string(),
    };
    tokio::spawn(pump(job));
    Ok((
        DetachedRunnerHandle {
            child: None,
            pid: 0,
            stdout_path,
            stderr_path,
            exit_path,
        },
        remote,
    ))
}

/// The environment of the provider CLI inside the guest: guest paths, the callback address when one is configured, and explicit credentials only.
fn guest_envs(
    profile: &SandboxProfile,
    provider: ProviderPlan,
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
) -> Vec<(String, String)> {
    let guest_workspace = profile.guest_workspace_dir();
    let guest_skills = format!("{}/skills", profile.guest_state_dir());
    let callback = profile.callback_url.trim();
    let mut out: Vec<(String, String)> = Vec::new();
    for (key, value) in base_envs.iter().chain(account_envs) {
        let helmroom_name = key
            .strip_prefix("HELMROOM_")
            .or_else(|| key.strip_prefix("CAPTAIN_"));
        let mapped = match helmroom_name {
            Some("URL") => (!callback.is_empty()).then(|| callback.to_string()),
            // why: with no address to call back to the token is of no use in the guest, so it stays out
            Some("TOKEN") => (!callback.is_empty()).then(|| value.clone()),
            Some("SHARED_DIR") => Some(guest_workspace.clone()),
            Some("SKILLS_DIR") => Some(guest_skills.clone()),
            Some("ACCOUNT_CLI") => Some(provider.binary_name().to_string()),
            Some("MISSION_ID" | "CREWMATE_ID" | "WORKER_ID" | "ACCOUNT_ID") => Some(value.clone()),
            Some(_) => None,
            None => GUEST_CREDENTIAL_ENV
                .contains(&key.as_str())
                .then(|| value.clone()),
        };
        if let Some(value) = mapped {
            out.retain(|(existing, _)| existing != key);
            out.push((key.clone(), value));
        }
    }
    out.push((
        "HELMROOM_SANDBOX".to_string(),
        profile.kind.as_str().to_string(),
    ));
    out
}

/// The command as it runs in the guest: the provider's own program name, with host folders in its arguments replaced by their guest counterparts.
fn guest_exec_spec(
    turn: &SandboxTurn,
    provider: ProviderPlan,
    args: &[String],
    envs: &[(String, String)],
    host_workdir: &Path,
) -> ExecSpec {
    let host_workspace = host_workdir.display().to_string();
    let host_skills = turn.host_skills_dir.display().to_string();
    let mut argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        // why: a `helmroom` CLI copied into the guest lives in its state folder, which is not on the image's PATH
        "PATH=\"$1:$PATH\"; export PATH; shift; exec \"$@\"".to_string(),
        "helmroom-run".to_string(),
        turn.guest_bin_dir(),
        provider.binary_name().to_string(),
    ];
    argv.extend(args.iter().map(|arg| {
        arg.replace(&host_skills, &turn.guest_skills_dir)
            .replace(&host_workspace, &turn.guest_workspace_dir)
    }));
    ExecSpec {
        argv,
        cwd: Some(turn.guest_workspace_dir.clone()),
        env: envs.to_vec(),
        timeout: None,
    }
}

fn append_stderr(path: &Path, line: &str) {
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = writeln!(file, "{}", redact_secrets(line));
    }
}

fn write_exit_code(exit_path: &Path, code: i32) {
    let tmp = PathBuf::from(format!("{}.tmp", exit_path.display()));
    // why: written beside and renamed, so the reader never sees a half-written number
    if std::fs::write(&tmp, format!("{code}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, exit_path);
    }
}

async fn pump(job: PumpJob) {
    // why: the turn is marked done even if this task ends early, so nothing waits on it forever
    let _done = DoneGuard {
        remote: Arc::clone(&job.remote),
        runs: Arc::clone(&job.runs),
        run_id: job.run_id.clone(),
    };
    let code = run_in_sandbox(&job).await;
    write_exit_code(&job.exit_path, code);
}

/// Prepares the VM, runs the provider CLI in it with its output going to the run files, and copies the agent's files back.
async fn run_in_sandbox(job: &PumpJob) -> i32 {
    let cancel = &job.remote.cancel;
    let turn = match job
        .manager
        .begin_turn(
            job.profile.clone(),
            &job.mission_id,
            job.worker_id.as_ref(),
            job.parent_worker_id.as_ref(),
            &job.skills,
            cancel,
        )
        .await
    {
        Ok(turn) => turn,
        Err(err) => {
            append_stderr(
                &job.stderr_path,
                &format!(
                    "Sandbox \"{}\" could not be prepared: {} {}",
                    job.profile.name, err.message, err.hint
                ),
            );
            return if cancel.is_cancelled() {
                EXIT_CANCELLED
            } else {
                EXIT_SANDBOX_FAILED
            };
        }
    };
    if cancel.is_cancelled() {
        return EXIT_CANCELLED;
    }
    for note in &turn.pushed.skipped {
        tracing::warn!(
            sandbox = turn.instance.id.as_str(),
            "workspace sync: {note}"
        );
    }

    let spec = guest_exec_spec(&turn, job.provider, &job.args, &job.envs, &job.host_workdir);
    let (tx, mut rx) = mpsc::channel::<ExecEvent>(256);
    let stdout_path = job.stdout_path.clone();
    let stderr_path = job.stderr_path.clone();
    let writer = tokio::spawn(async move {
        let open = |path: PathBuf| async move {
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(path)
                .await
                .ok()
        };
        let mut out_file = open(stdout_path).await;
        let mut err_file = open(stderr_path).await;
        while let Some(event) = rx.recv().await {
            let (file, bytes) = match event {
                ExecEvent::Stdout(bytes) => (&mut out_file, bytes),
                ExecEvent::Stderr(bytes) => (&mut err_file, bytes),
            };
            if let Some(file) = file.as_mut() {
                let _ = file.write_all(&bytes).await;
                let _ = file.flush().await;
            }
        }
    });
    let outcome = turn
        .driver
        .exec_stream(&turn.ctx, &turn.instance.provider_vm_id, &spec, &tx, cancel)
        .await;
    drop(tx);
    let _ = writer.await;

    // why: what the agent wrote is copied back whatever way the turn ended, so a stopped or failed turn loses no work
    match job.manager.finish_turn(&turn).await {
        Ok(report) => {
            for note in &report.skipped {
                tracing::warn!(
                    sandbox = turn.instance.id.as_str(),
                    "workspace sync: {note}"
                );
            }
        }
        Err(err) => append_stderr(
            &job.stderr_path,
            &format!(
                "Files changed in the sandbox could not be copied back: {} {}",
                err.message, err.hint
            ),
        ),
    }
    match outcome {
        Ok(outcome) if outcome.canceled => EXIT_CANCELLED,
        Ok(outcome) if outcome.timed_out => EXIT_TIMED_OUT,
        Ok(outcome) => outcome.exit_code,
        Err(err) => {
            append_stderr(
                &job.stderr_path,
                &format!(
                    "The command could not run in sandbox \"{}\": {} {}",
                    job.profile.name, err.message, err.hint
                ),
            );
            if cancel.is_cancelled() {
                EXIT_CANCELLED
            } else {
                EXIT_SANDBOX_FAILED
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helmroom_core::sandbox::{SandboxCapabilities, SandboxKind};

    fn profile(callback_url: &str) -> SandboxProfile {
        serde_json::from_value(serde_json::json!({
            "id": "sbx-0123456789ab",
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
            "callback_url": callback_url,
            "extra_config_json": "",
            "enabled": true,
            "is_default": false,
            "capabilities": SandboxCapabilities::for_kind(SandboxKind::Rackbay),
            "last_probe_ok": null,
            "last_probe_detail": "",
            "last_probed_at": null,
            "created_at": 1,
            "updated_at": 1
        }))
        .expect("profile fixture")
    }

    fn pairs(raw: &[(&str, &str)]) -> Vec<(String, String)> {
        raw.iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn get<'a>(envs: &'a [(String, String)], key: &str) -> Option<&'a str> {
        envs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    #[test]
    fn the_guest_environment_holds_guest_paths_and_explicit_credentials_only() {
        let base = pairs(&[
            ("HELMROOM_TOKEN", "hr_tok_scoped"),
            ("HELMROOM_URL", "http://127.0.0.1:7600"),
            ("HELMROOM_MISSION_ID", "m-1"),
            (
                "HELMROOM_SHARED_DIR",
                "/home/op/.local/share/helmroom/shared/m-1",
            ),
            (
                "HELMROOM_SKILLS_DIR",
                "/home/op/.local/share/helmroom/skills",
            ),
            ("HELMROOM_CREWMATE_ID", "w-1"),
            ("HELMROOM_ACCOUNT_CLI", "/home/op/bin/claude-acc1"),
            ("HELMROOM_BIN", "/home/op/.cargo/bin/helmroom"),
            ("CAPTAIN_TOKEN", "hr_tok_scoped"),
            ("CAPTAIN_URL", "http://127.0.0.1:7600"),
        ]);
        let account = pairs(&[
            ("CLAUDE_CONFIG_DIR", "/home/op/.claude-acc1"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "sk-ant-oat-explicit"),
            ("CODEX_HOME", "/home/op/.codex"),
            ("XDG_DATA_HOME", "/home/op/.local/share"),
            ("OPENROUTER_API_KEY", "sk-or-explicit"),
            ("SSH_AUTH_SOCK", "/run/user/1000/ssh"),
            ("AWS_SECRET_ACCESS_KEY", "host-secret"),
        ]);

        let with_callback = guest_envs(
            &profile("https://helmroom.example.com"),
            ProviderPlan::Claude,
            &base,
            &account,
        );
        assert_eq!(
            get(&with_callback, "HELMROOM_URL"),
            Some("https://helmroom.example.com")
        );
        assert_eq!(get(&with_callback, "HELMROOM_TOKEN"), Some("hr_tok_scoped"));
        assert_eq!(
            get(&with_callback, "HELMROOM_SHARED_DIR"),
            Some("/workspace")
        );
        assert_eq!(
            get(&with_callback, "HELMROOM_SKILLS_DIR"),
            Some("/var/lib/helmroom/skills")
        );
        assert_eq!(get(&with_callback, "HELMROOM_ACCOUNT_CLI"), Some("claude"));
        assert_eq!(get(&with_callback, "HELMROOM_MISSION_ID"), Some("m-1"));
        assert_eq!(get(&with_callback, "HELMROOM_CREWMATE_ID"), Some("w-1"));
        assert_eq!(
            get(&with_callback, "CLAUDE_CODE_OAUTH_TOKEN"),
            Some("sk-ant-oat-explicit")
        );
        assert_eq!(
            get(&with_callback, "OPENROUTER_API_KEY"),
            Some("sk-or-explicit")
        );
        assert_eq!(get(&with_callback, "HELMROOM_SANDBOX"), Some("rackbay"));
        for host_only in [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "XDG_DATA_HOME",
            "SSH_AUTH_SOCK",
            "AWS_SECRET_ACCESS_KEY",
            "HELMROOM_BIN",
        ] {
            assert_eq!(get(&with_callback, host_only), None, "{host_only}");
        }
        assert!(
            with_callback.iter().all(|(_, v)| !v.contains("/home/op")),
            "no host path enters the guest: {with_callback:?}"
        );

        let without_callback = guest_envs(&profile(""), ProviderPlan::Claude, &base, &account);
        for absent in [
            "HELMROOM_URL",
            "HELMROOM_TOKEN",
            "CAPTAIN_URL",
            "CAPTAIN_TOKEN",
        ] {
            assert_eq!(
                get(&without_callback, absent),
                None,
                "{absent} stays on the host when no callback address is configured"
            );
        }
        assert_eq!(get(&without_callback, "HELMROOM_MISSION_ID"), Some("m-1"));
    }
}
