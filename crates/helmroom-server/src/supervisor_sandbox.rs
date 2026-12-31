//! Runs a turn's provider CLI inside a sandbox VM instead of on this machine.
// why: a sandboxed turn writes the same three run files a local one does, so everything that reads a turn (the stream parser, usage, cancel, replies) works unchanged; a turn with no sandbox profile takes the first branch and never touches anything here

use crate::sandbox::manager::TurnPlacement;
use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use helmroom_core::CaptainError;
use helmroom_core::auth::Principal;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::sandbox::{SANDBOX_CLI_LOGIN_PROVIDERS, SandboxInstanceId, SandboxProfile};
use helmroom_core::security::redact_secrets;
use helmroom_core::skills::AttachedSkillRef;
use helmroom_core::types::{MissionId, SandboxRunNote, WorkerId};
use parking_lot::Mutex;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::mpsc;

use super::{
    ArgvLimits, DetachedRunnerHandle, HarnessRunOutcome, RunStateTarget, create_private_run_file,
    looks_like_auth_failure, resolve_attached_skills_for_target, resolve_run_actor_name,
    run_state_key, spawn_detached_harness, spill_oversized_args, strip_benign_shim_stderr,
    with_workdir_args,
};
use crate::sandbox::auth_sync::{self, GUEST_CREDENTIAL_ENV, LoginIssue, LoginSeat};
use crate::sandbox::http_util::{ProviderFailure, http_status_of, lead_line, provider_failure};
use crate::sandbox::{
    CancelToken, ExecEvent, ExecSpec, LoginSource, LoginSyncOutcome, SandboxManager, SandboxTurn,
    TurnStage as PrepareStage,
};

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

/// What became of the account's local CLI login for one turn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) enum LoginNote {
    /// The turn has no VM yet, or its account passes a token instead of a login file.
    #[default]
    Off,
    /// The profile the turn's VM belongs to does not copy this provider's login.
    NotAsked {
        /// The name of that profile. In a Captain's pool it need not be the first one.
        profile: String,
        /// True when the profile copies the logins of other providers.
        others: bool,
    },
    /// The VM holds the login, copied in this turn or an earlier one.
    InGuest { instance: SandboxInstanceId },
    /// The profile asks for the login, and there was none to copy.
    Missing(LoginIssue),
}

/// How far a sandboxed turn has come, as the room shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnStage {
    Waiting(usize, u32),
    Host,
    /// The VM is being found, woken or created.
    StartingVm,
    /// The VM runs; the workspace and the attached skills are being copied into it.
    Copying,
    /// The provider CLI runs in the VM.
    Running,
}

impl TurnStage {
    const fn note_stage(self) -> &'static str {
        match self {
            Self::Waiting(..) | Self::StartingVm => SandboxRunNote::STARTING_VM,
            Self::Host => SandboxRunNote::RUNNING,
            Self::Copying => SandboxRunNote::COPYING,
            Self::Running => SandboxRunNote::RUNNING,
        }
    }
}

/// What a turn says when its VM could not be made ready, or its command could not be run in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SandboxFailure {
    /// The whole chat message. It carries its own suggested fix, so none is guessed from the wording.
    pub(super) reply: String,
    /// One plain line for the room's sandbox pill.
    pub(super) summary: String,
    /// True when the provider CLI never ran because the VM could not be made ready.
    pub(super) before_start: bool,
}

/// A turn that runs in a VM, as the rest of the supervisor sees it.
#[derive(Debug)]
pub(super) struct RemoteRun {
    /// Fires to stop the turn: the command in the guest is killed and the turn ends as cancelled.
    pub(super) cancel: CancelToken,
    /// Fires once the turn's files were copied back and its exit code was written.
    pub(super) done: CancelToken,
    pub(super) state_key: String,
    /// Where attached skills live in the guest, so reads of them are recognized in the stream.
    pub(super) guest_skills_dir: Mutex<String>,
    /// The provider's display name, for the lines the room shows.
    provider_name: Mutex<&'static str>,
    /// The Captain or crewmate the turn belongs to.
    pub(super) agent_name: String,
    /// No credential of the agent's account entered the VM as a variable, because the account is signed in on this machine only.
    pub(super) host_only_account: bool,
    // why: the task that runs the turn cannot reach the supervisor, so it leaves its progress here and the loop that tails the turn reports it
    stage: Mutex<TurnStage>,
    failure: Mutex<Option<SandboxFailure>>,
    login: Mutex<LoginNote>,
}

impl RemoteRun {
    pub(super) fn stage(&self) -> TurnStage {
        *self.stage.lock()
    }

    fn set_stage(&self, stage: TurnStage) {
        *self.stage.lock() = stage;
    }

    fn provider_name(&self) -> &'static str {
        *self.provider_name.lock()
    }

    pub(super) fn failure(&self) -> Option<SandboxFailure> {
        self.failure.lock().clone()
    }

    fn login_note(&self) -> LoginNote {
        self.login.lock().clone()
    }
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

/// The possessive of a name, as in "Atlas's VM".
fn possessive(name: &str) -> String {
    format!("{name}'s")
}

/// What the room says about a VM that could not be made ready. The provider CLI never ran, so it is not named.
fn start_failure(provider: &str, agent: &str, err: &CaptainError) -> SandboxFailure {
    let lead = lead_line(&err.message);
    let status = http_status_of(&err.message);
    let with_status = |words: &str| match status {
        Some(code) => format!("{words}, HTTP {code}"),
        None => words.to_string(),
    };
    let (cause, fix) = match provider_failure(&err.message) {
        ProviderFailure::Credential if status == Some(403) => (
            Some(with_status("access denied")),
            format!(
                "Check that the account behind the {provider} credential may use sandboxes, or store another one on the profile in Settings -> Sandboxes."
            ),
        ),
        ProviderFailure::Credential => (
            Some(with_status("credential rejected")),
            format!(
                "Check the {provider} credential on the profile in Settings -> Sandboxes, then send your message again."
            ),
        ),
        ProviderFailure::Outage => (
            Some(with_status("temporarily unavailable")),
            format!("Try again in a moment. If it keeps failing, check {provider}'s status page."),
        ),
        ProviderFailure::Unreachable => (
            Some("could not be reached".to_string()),
            format!(
                "Check the profile's endpoint URL in Settings -> Sandboxes and that this machine can reach {provider}, then send your message again."
            ),
        ),
        ProviderFailure::TimedOut => (
            Some("no response in time".to_string()),
            format!("Try again in a moment; {provider} may be slow or down."),
        ),
        ProviderFailure::Other => (None, err.hint.trim().to_string()),
    };
    let owner = possessive(agent);
    let (headline, summary) = match cause {
        Some(cause) => (
            format!("{provider} could not start {owner} VM ({cause})."),
            format!("{provider}: {cause}"),
        ),
        // why: the provider's own sentence already names it, and naming it twice reads like a stutter
        None if lead.starts_with(provider) => (
            format!("{owner} VM could not start: {lead}"),
            lead.to_string(),
        ),
        None => (
            format!("{provider} could not start {owner} VM: {lead}"),
            lead.to_string(),
        ),
    };
    let mut reply = headline;
    reply.push_str("\n\nSuggested fix: ");
    if !fix.is_empty() {
        reply.push_str(&fix);
        reply.push(' ');
    }
    // why: the promise that a sandboxed agent never moves onto the host is repeated where someone might wonder
    reply.push_str("Nothing ran on this machine instead.");
    SandboxFailure {
        reply: redact_secrets(&reply),
        summary: redact_secrets(&summary),
        before_start: true,
    }
}

/// What the room says when the VM runs but the command could not be run in it.
fn exec_failure(provider: &str, agent: &str, err: &CaptainError) -> SandboxFailure {
    let lead = lead_line(&err.message);
    let owner = possessive(agent);
    let mut reply = if lead.starts_with(provider) {
        format!("{owner} turn could not run in its VM: {lead}")
    } else {
        format!("{provider} could not run {owner} turn in its VM: {lead}")
    };
    let fix = err.hint.trim();
    if !fix.is_empty() {
        reply.push_str("\n\nSuggested fix: ");
        reply.push_str(fix);
    }
    SandboxFailure {
        reply: redact_secrets(&reply),
        summary: redact_secrets(lead),
        before_start: false,
    }
}

/// What the room says when a profile asks for the account's CLI login in the VM and it could not be put there. The provider CLI never ran.
fn login_failure(sandbox: &str, agent: &str, cli: &str, err: &CaptainError) -> SandboxFailure {
    let lead = lead_line(&err.message);
    let owner = possessive(agent);
    let mut reply =
        format!("{owner} {cli} login could not be copied into its {sandbox} VM: {lead}");
    reply.push_str("\n\nSuggested fix: ");
    let fix = err.hint.trim();
    if !fix.is_empty() {
        reply.push_str(fix);
        reply.push(' ');
    }
    reply.push_str("Nothing ran on this machine instead.");
    SandboxFailure {
        reply: redact_secrets(&reply),
        summary: redact_secrets(&format!("{cli} login not copied: {lead}")),
        before_start: true,
    }
}

/// How the login of an account that is signed in on this machine only could reach the VM after all. `name` is the provider's.
// why: a Captain's pool may hold several profiles, so the one whose VM ran the turn is named; turning the copy on for another one would change nothing for this VM
fn login_sync_hint(name: &str, note: &LoginNote) -> String {
    match note {
        LoginNote::NotAsked {
            profile,
            others: true,
        } => format!(
            "The sandbox profile \"{profile}\" copies CLI logins into its VMs, but not the one of {name}: select {name} under \"Sync local CLI logins into VMs\" for that profile in Settings -> Sandboxes."
        ),
        LoginNote::NotAsked {
            profile,
            others: false,
        } => format!(
            "To copy this machine's CLI login into the VMs of the sandbox profile \"{profile}\" instead, turn on \"Sync local CLI logins into VMs\" for it in Settings -> Sandboxes."
        ),
        _ => "To copy this machine's CLI login into the VMs of this agent's sandbox profile instead, turn on \"Sync local CLI logins into VMs\" for it in Settings -> Sandboxes.".to_string(),
    }
}

/// Tells the room where a sandboxed turn is, the moment it moves on.
// why: the VM row and its state are written by the task that runs the turn; publishing here sends them to the console now instead of when the turn ends
pub(super) fn report_stage(
    state_target: &RunStateTarget<'_>,
    remote: &RemoteRun,
    stage: TurnStage,
) {
    let sup = state_target.sup;
    if stage == TurnStage::Host {
        sup.clear_sandbox_note(&remote.state_key);
        state_target.set(
            "thinking",
            "Running on this machine because a sandbox was unavailable.",
        );
        return;
    }
    let waiting = if let TurnStage::Waiting(used, limit) = stage {
        format!("Waiting for a VM slot ({used}/{limit} in use)…")
    } else {
        String::new()
    };
    sup.set_sandbox_note(
        &remote.state_key,
        SandboxRunNote {
            stage: stage.note_stage().to_string(),
            provider: remote.provider_name().to_string(),
            detail: waiting.clone(),
        },
    );
    let (phase, detail) = match stage {
        TurnStage::Waiting(..) | TurnStage::Host => ("starting", waiting),
        TurnStage::StartingVm => (
            "starting",
            format!("Starting VM in {}...", remote.provider_name()),
        ),
        TurnStage::Copying => ("starting", "Copying workspace...".to_string()),
        TurnStage::Running => (
            "thinking",
            format!(
                "Running {} in {}...",
                remote.agent_name,
                remote.provider_name()
            ),
        ),
    };
    state_target.set(phase, detail);
    let sys = Principal::operator(state_target.workspace_id.clone(), "system:supervisor");
    sup.publish_latest_events(&sys, 0);
}

/// Rewrites the outcome of a sandboxed turn that failed for a reason the provider CLI had no part in, and records it for the room.
pub(super) fn settle_outcome(
    state_target: &RunStateTarget<'_>,
    remote: &RemoteRun,
    provider: ProviderPlan,
    out: &mut HarnessRunOutcome,
) {
    let sup = state_target.sup;
    if let Some(failure) = remote.failure() {
        if failure.before_start {
            sup.set_sandbox_note(
                &remote.state_key,
                SandboxRunNote {
                    stage: SandboxRunNote::FAILED.to_string(),
                    provider: remote.provider_name().to_string(),
                    detail: failure.summary,
                },
            );
        } else {
            sup.clear_sandbox_note(&remote.state_key);
        }
        // why: the reply is the whole story, so nothing from the run files is added under it and nothing is guessed from its wording
        out.failure_reason = failure.reply;
        out.stderr_raw.clear();
        out.raw_error_json.clear();
        out.sandbox_failed = true;
        return;
    }
    sup.clear_sandbox_note(&remote.state_key);
    if remote.stage() == TurnStage::Host || !remote.host_only_account || out.succeeded_cleanly() {
        return;
    }
    let stderr = strip_benign_shim_stderr(&out.stderr_raw);
    let said = [
        out.failure_reason.as_str(),
        stderr.as_str(),
        out.raw_error_json.as_str(),
    ]
    .into_iter()
    .map(str::trim)
    .find(|text| !text.is_empty())
    .unwrap_or("");
    let combined = format!(
        "{}\n{}\n{}",
        out.failure_reason, out.stderr_raw, out.raw_error_json
    )
    .to_ascii_lowercase();
    if !looks_like_auth_failure(&combined) {
        return;
    }
    let name = provider.display_name();
    let sandbox = remote.provider_name();
    let quoted: String = said
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(240)
        .collect();
    let mut reply = format!("{name} could not sign in inside {sandbox}.");
    if !quoted.trim().is_empty() {
        reply.push('\n');
        reply.push_str(quoted.trim());
    }
    let fix = match remote.login_note() {
        LoginNote::InGuest { instance } => {
            // why: what the VM holds may no longer be what was copied, so the next turn sends the login again instead of trusting the record
            if let Some(manager) = sup.sandboxes() {
                manager.forget_cli_login(&instance, provider);
            }
            format!(
                "The login of this {name} account was copied from this machine into the VM, and {name} did not accept it there. Sign in to {name} again on this machine, then send your message again. If it keeps failing, add a transferable token account."
            )
        }
        LoginNote::Missing(issue) => format!(
            "CLI login sync is on for this sandbox profile, but there was no {name} login to copy. {} {}",
            issue.reason(provider),
            issue.fix(provider)
        ),
        // why: the seat works on this machine, so "reconnect this seat" would send the user in a circle
        note @ (LoginNote::Off | LoginNote::NotAsked { .. }) => {
            let mut fix = format!(
                "This {name} account is signed in on this machine only, so it cannot be used inside {sandbox}. Add a transferable token account or run this agent on this machine."
            );
            if SANDBOX_CLI_LOGIN_PROVIDERS.contains(&provider) {
                fix.push(' ');
                fix.push_str(&login_sync_hint(name, &note));
            }
            fix
        }
    };
    reply.push_str("\n\nSuggested fix: ");
    reply.push_str(&fix);
    out.failure_reason = redact_secrets(&reply);
    out.stderr_raw.clear();
    out.raw_error_json.clear();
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
    resolved: PathBuf,
    base_envs: Vec<(String, String)>,
    account_envs: Vec<(String, String)>,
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
    // why: what the last turn's VM did says nothing about this turn, wherever this one runs
    state_target.sup.clear_sandbox_note(&run_state_key(
        state_target.mission_id,
        state_target.worker_id,
    ));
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
        resolved,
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
    resolved: &Path,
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
    let envs = guest_envs(&profile, provider, base_envs, account_envs);
    let remote = Arc::new(RemoteRun {
        cancel: CancelToken::new(),
        done: CancelToken::new(),
        state_key: run_state_key(state_target.mission_id, state_target.worker_id),
        guest_skills_dir: Mutex::new(format!("{}/skills", profile.guest_state_dir())),
        provider_name: Mutex::new(profile.kind.display_name()),
        agent_name: resolve_run_actor_name(state_target),
        host_only_account: !carries_credential(&envs),
        stage: Mutex::new(TurnStage::StartingVm),
        failure: Mutex::new(None),
        login: Mutex::new(LoginNote::Off),
    });
    sup.sandbox_runs
        .lock()
        .insert(run_id.to_string(), Arc::clone(&remote));
    report_stage(state_target, &remote, TurnStage::StartingVm);
    let job = PumpJob {
        resolved: resolved.to_owned(),
        base_envs: base_envs.to_vec(),
        account_envs: account_envs.to_vec(),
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

/// The login a turn copies into its VM, if any.
// why: a login file is copied only for a profile that opted in for this provider, and only for an account that passes no token of its own; every other turn leaves the files on this machine alone
fn turn_login(
    profile: &SandboxProfile,
    provider: ProviderPlan,
    resolved: &Path,
    guest_envs: &[(String, String)],
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
) -> Option<LoginSource> {
    (!carries_credential(guest_envs) && profile.sync_cli_login_allowed(provider))
        .then(|| login_source(provider, resolved, base_envs, account_envs))
}

/// Which login a turn would copy into its VM: the account it runs as, and where that account's CLI keeps its login on this machine.
// why: the folder is the one a turn of the same account uses here, so the VM gets the login the account really has and never another account's
fn login_source(
    provider: ProviderPlan,
    resolved: &Path,
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
) -> LoginSource {
    let value_of = |envs: &[(String, String)], name: &str| {
        envs.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    LoginSource {
        account_id: value_of(base_envs, "HELMROOM_ACCOUNT_ID").unwrap_or_default(),
        seat: LoginSeat {
            provider,
            explicit_dir: auth_sync::home_variable(provider)
                .and_then(|name| value_of(account_envs, name))
                .map(PathBuf::from),
            program: Some(resolved.to_path_buf()),
            search_path: super::provider_search_dirs(resolved),
        },
    }
}

/// True when the guest environment holds a credential of the agent's account.
fn carries_credential(envs: &[(String, String)]) -> bool {
    envs.iter().any(|(key, value)| {
        GUEST_CREDENTIAL_ENV.contains(&key.as_str()) && !value.trim().is_empty()
    })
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

/// Keep the same run files and cancellation handle while using only the
/// operator-approved host environment. No guest credentials or paths are reused.
async fn run_locally(job: &PumpJob, notice: &str) -> std::io::Result<i32> {
    let mut cmd = super::provider_command(&job.resolved);
    super::strip_host_provider_envs(&mut cmd);
    if let Some(bin) = super::resolve_helmroom_cli_binary() {
        cmd.env("HELMROOM_BIN", &bin).env("CAPTAIN_BIN", bin);
    }
    cmd.args(&job.args)
        .current_dir(&job.host_workdir)
        .stdin(std::process::Stdio::null())
        .stdout(create_private_run_file(&job.stdout_path)?)
        .stderr(create_private_run_file(&job.stderr_path)?)
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    for (key, value) in job.base_envs.iter().chain(&job.account_envs) {
        cmd.env(key, value);
    }
    if job.remote.cancel.is_cancelled() {
        return Ok(EXIT_CANCELLED);
    }
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let mut guard = super::KillOnDrop(pid);
    if let Some((_, path)) = job
        .base_envs
        .iter()
        .find(|(key, _)| key == "HELMROOM_SKILLS_DIR")
    {
        *job.remote.guest_skills_dir.lock() = path.clone();
    }
    job.remote.set_stage(TurnStage::Host);
    if let Err(err) = job.manager.record_host_fallback(
        &job.profile,
        &job.mission_id,
        job.worker_id.as_ref(),
        notice,
    ) {
        tracing::error!(reason=%err,"could not record local fallback");
        append_stderr(&job.stderr_path, notice);
    }
    let status = tokio::select! {
        ()=job.remote.cancel.cancelled()=>{
            if let Some(pid)=pid{super::kill_process_tree(pid,true).await;}
            let _=child.kill().await;
            EXIT_CANCELLED
        }
        result=child.wait()=>result?.code().unwrap_or(EXIT_SANDBOX_FAILED)
    };
    guard.0 = None;
    if let Some(pid) = pid {
        super::kill_process_tree(pid, false).await;
    }
    Ok(status)
}

/// Prepares the VM, runs the provider CLI in it with its output going to the run files, and copies the agent's files back.
async fn run_in_sandbox(job: &PumpJob) -> i32 {
    let cancel = &job.remote.cancel;
    let remote = Arc::clone(&job.remote);
    let on_stage = move |stage: PrepareStage| {
        remote.set_stage(match stage {
            PrepareStage::Waiting(used, limit) => TurnStage::Waiting(used, limit),
            PrepareStage::StartingVm(kind) => {
                *remote.provider_name.lock() = kind.display_name();
                TurnStage::StartingVm
            }
            PrepareStage::CopyingWorkspace => TurnStage::Copying,
        });
    };
    let turn = match job
        .manager
        .begin_turn(
            job.profile.clone(),
            &job.mission_id,
            job.worker_id.as_ref(),
            job.parent_worker_id.as_ref(),
            &job.skills,
            cancel,
            &on_stage,
        )
        .await
    {
        Ok(TurnPlacement::Remote(turn)) => turn,
        Ok(TurnPlacement::Local(notice)) => {
            if cancel.is_cancelled() {
                return EXIT_CANCELLED;
            }
            return match run_locally(job, &notice).await {
                Ok(code) => code,
                Err(err) => {
                    append_stderr(&job.stderr_path, &format!("Local fallback failed: {err}"));
                    EXIT_SANDBOX_FAILED
                }
            };
        }
        Err(err) => {
            if cancel.is_cancelled() {
                return EXIT_CANCELLED;
            }
            tracing::warn!(
                profile = job.profile.id.as_str(),
                error = %err.message,
                "a sandbox could not be prepared for a turn"
            );
            // why: the provider CLI never ran, so the failure is kept apart from its error output and the room does not blame it
            *job.remote.failure.lock() = Some(start_failure(
                job.remote.provider_name(),
                &job.remote.agent_name,
                &err,
            ));
            return EXIT_SANDBOX_FAILED;
        }
    };
    if cancel.is_cancelled() {
        return EXIT_CANCELLED;
    }
    *job.remote.provider_name.lock() = turn.profile.kind.display_name();
    *job.remote.guest_skills_dir.lock() = turn.guest_skills_dir.clone();
    let envs = guest_envs(
        &turn.profile,
        job.provider,
        &job.base_envs,
        &job.account_envs,
    );
    // why: in a Captain's pool the VM need not belong to the profile the turn set out with, so the profile of the VM decides what is copied, and the opt-in of another profile never does
    let login = turn_login(
        &turn.profile,
        job.provider,
        &job.resolved,
        &envs,
        &job.base_envs,
        &job.account_envs,
    );
    match &login {
        Some(source) => {
            match job.manager.sync_cli_login(&turn, source, cancel).await {
                Ok(LoginSyncOutcome::Copied { .. } | LoginSyncOutcome::AlreadyThere) => {
                    *job.remote.login.lock() = LoginNote::InGuest {
                        instance: turn.instance.id.clone(),
                    };
                }
                Ok(LoginSyncOutcome::Skipped(issue)) => {
                    *job.remote.login.lock() = LoginNote::Missing(issue);
                }
                Err(err) => {
                    if cancel.is_cancelled() {
                        return EXIT_CANCELLED;
                    }
                    tracing::warn!(
                        profile = turn.profile.id.as_str(),
                        provider = job.provider.id(),
                        error = %err.message,
                        "a CLI login could not be copied into a sandbox"
                    );
                    // why: the profile asks for this login in the VM, so a turn that cannot have it ends here instead of running signed out
                    *job.remote.failure.lock() = Some(login_failure(
                        job.remote.provider_name(),
                        &job.remote.agent_name,
                        job.provider.display_name(),
                        &err,
                    ));
                    return EXIT_SANDBOX_FAILED;
                }
            }
            if cancel.is_cancelled() {
                return EXIT_CANCELLED;
            }
        }
        None if !turn.profile.sync_cli_login_allowed(job.provider) => {
            *job.remote.login.lock() = LoginNote::NotAsked {
                profile: turn.profile.name.clone(),
                others: turn.profile.sync_cli_logins_enabled(),
            };
        }
        // An account that passes a token of its own needs no login file.
        None => {}
    }
    job.remote.set_stage(TurnStage::Running);
    for note in &turn.pushed.skipped {
        tracing::warn!(
            sandbox = turn.instance.id.as_str(),
            "workspace sync: {note}"
        );
    }

    let spec = guest_exec_spec(&turn, job.provider, &job.args, &envs, &job.host_workdir);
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
            if cancel.is_cancelled() {
                return EXIT_CANCELLED;
            }
            tracing::warn!(
                profile = job.profile.id.as_str(),
                error = %err.message,
                "a command could not be run in a sandbox"
            );
            *job.remote.failure.lock() = Some(exec_failure(
                job.remote.provider_name(),
                &job.remote.agent_name,
                &err,
            ));
            EXIT_SANDBOX_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helmroom_core::sandbox::{SandboxCapabilities, SandboxKind};

    fn profile(callback_url: &str) -> SandboxProfile {
        profile_with(callback_url, "")
    }

    fn profile_with(callback_url: &str, extra_config_json: &str) -> SandboxProfile {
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
            "extra_config_json": extra_config_json,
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

    #[test]
    fn a_turn_names_the_login_of_its_own_account_and_provider() {
        let base = pairs(&[
            ("HELMROOM_ACCOUNT_ID", "acc-0a1b2c3d"),
            ("HELMROOM_ACCOUNT_CLI", "/home/op/bin/claude-acc1"),
        ]);
        let account = pairs(&[
            ("CLAUDE_CONFIG_DIR", "/home/op/.claude-acc1"),
            ("CODEX_HOME", "/home/op/.codex-work"),
            ("GROK_HOME", "  "),
            ("HOME", "/home/someone-else"),
        ]);
        let program = Path::new("/home/op/bin/claude-acc1");
        for (provider, folder) in [
            (ProviderPlan::Claude, Some("/home/op/.claude-acc1")),
            (ProviderPlan::Codex, Some("/home/op/.codex-work")),
            // A blank folder is no folder, and a variable of another provider is never read.
            (ProviderPlan::Grok, None),
            (ProviderPlan::Gemini, None),
            (ProviderPlan::OpenRouter, None),
        ] {
            let source = login_source(provider, program, &base, &account);
            assert_eq!(source.account_id, "acc-0a1b2c3d", "{provider:?}");
            assert_eq!(
                source.seat,
                LoginSeat {
                    provider,
                    explicit_dir: folder.map(PathBuf::from),
                    program: Some(program.to_path_buf()),
                    // why: a wrapper that ends in a bare program name runs whichever one a turn on this machine would find
                    search_path: crate::supervisor::provider_search_dirs(program),
                },
                "{provider:?}"
            );
        }
        // A turn without a connected account has no id and no folder of its own.
        let bare = login_source(ProviderPlan::Codex, Path::new("codex"), &[], &[]);
        assert_eq!(bare.account_id, "");
        assert_eq!(bare.seat.explicit_dir, None);
    }

    #[test]
    fn a_login_is_copied_only_for_an_opted_in_profile_and_an_account_without_a_token() {
        let base = pairs(&[("HELMROOM_ACCOUNT_ID", "acc-0a1b2c3d")]);
        let host_only = pairs(&[("CODEX_HOME", "/home/op/.codex-work")]);
        let program = Path::new("/usr/bin/codex");
        let login_for = |extra: &str, provider: ProviderPlan, account: &[(String, String)]| {
            let profile = profile_with("", extra);
            let envs = guest_envs(&profile, provider, &base, account);
            turn_login(&profile, provider, program, &envs, &base, account)
        };

        // Off unless the profile says so, in so many words.
        for extra in [
            "",
            "{}",
            "{\"sync_cli_logins\":false}",
            "{\"sync_cli_logins\":\"true\"}",
            "{\"sync_cli_logins\":1}",
            "{\"sync_cli_providers\":[\"codex\"]}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":\"codex\"}",
            "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"codex\",\"everything\"]}",
        ] {
            assert_eq!(
                login_for(extra, ProviderPlan::Codex, &host_only),
                None,
                "{extra}"
            );
        }

        // On for every provider whose login is a file, or for the ones the profile lists.
        let all = "{\"sync_cli_logins\":true}";
        for provider in [
            ProviderPlan::Codex,
            ProviderPlan::Claude,
            ProviderPlan::Grok,
            ProviderPlan::Gemini,
        ] {
            let login = login_for(all, provider, &host_only).expect("a login to copy");
            assert_eq!(login.seat.provider, provider);
            assert_eq!(login.account_id, "acc-0a1b2c3d");
        }
        for provider in [
            ProviderPlan::OpenCode,
            ProviderPlan::OpenCodeGo,
            ProviderPlan::OpenRouter,
        ] {
            assert_eq!(login_for(all, provider, &host_only), None, "{provider:?}");
        }
        let some = "{\"sync_cli_logins\":true,\"sync_cli_providers\":[\"codex\",\"grok\"]}";
        assert!(login_for(some, ProviderPlan::Codex, &host_only).is_some());
        assert!(login_for(some, ProviderPlan::Grok, &host_only).is_some());
        assert_eq!(login_for(some, ProviderPlan::Claude, &host_only), None);
        assert_eq!(login_for(some, ProviderPlan::Gemini, &host_only), None);

        // An account that passes a token into the VM needs no file, so none is read for it.
        for (provider, variable) in [
            (ProviderPlan::Claude, "CLAUDE_CODE_OAUTH_TOKEN"),
            (ProviderPlan::Codex, "OPENAI_API_KEY"),
            (ProviderPlan::Grok, "XAI_API_KEY"),
        ] {
            let with_token = pairs(&[
                ("CODEX_HOME", "/home/op/.codex-work"),
                (variable, "stand-in-token-value"),
            ]);
            assert_eq!(login_for(all, provider, &with_token), None, "{variable}");
            // A token variable that is set but blank is no token.
            let blank = pairs(&[(variable, "  ")]);
            assert!(login_for(all, provider, &blank).is_some(), "{variable}");
        }
    }

    #[test]
    fn the_hint_names_the_profile_whose_vm_ran_the_turn() {
        // A profile that copies nothing is the one to switch on, by name: a pool may hold others.
        assert_eq!(
            login_sync_hint(
                "Claude",
                &LoginNote::NotAsked {
                    profile: "Backup rack".to_string(),
                    others: false,
                }
            ),
            "To copy this machine's CLI login into the VMs of the sandbox profile \"Backup rack\" instead, turn on \"Sync local CLI logins into VMs\" for it in Settings -> Sandboxes."
        );
        // A profile that copies other providers' logins is on already, so it is not said to be off.
        assert_eq!(
            login_sync_hint(
                "Claude",
                &LoginNote::NotAsked {
                    profile: "Backup rack".to_string(),
                    others: true,
                }
            ),
            "The sandbox profile \"Backup rack\" copies CLI logins into its VMs, but not the one of Claude: select Claude under \"Sync local CLI logins into VMs\" for that profile in Settings -> Sandboxes."
        );
        // With no VM there is no profile to name.
        assert_eq!(
            login_sync_hint("Claude", &LoginNote::Off),
            "To copy this machine's CLI login into the VMs of this agent's sandbox profile instead, turn on \"Sync local CLI logins into VMs\" for it in Settings -> Sandboxes."
        );
    }
}
