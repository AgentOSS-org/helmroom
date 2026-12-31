use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use helmroom_core::auth::{ActorType, Principal, Scope};
use helmroom_core::clock::{Clock, SystemClock, Timestamp};
use helmroom_core::contract::{
    CancelTurnMode, CreateAccountRequest, CreateProjectRequest, DestroyWorkerResponse,
    ReassignWorkerResponse, SpindownWorkerResponse, WorkerHandoffSummary,
};
use helmroom_core::error::{CaptainError, ErrorCode};
use helmroom_core::platform::{
    WINDOWS_NO_WINDOW, expand_home, find_executable_at, find_executable_in_dir,
    resolve_launch_target, user_home_dir,
};
use helmroom_core::provider::{
    CACHE_TTL_5M_SECS, ProviderPlan, ProviderStatus, ReasoningEffort, StreamEvent,
    StreamUsageDelta, build_resume_command_with_system, build_start_command_with_system,
    lookup_model, parse_stream_frame,
};
use helmroom_core::security::MAX_MESSAGE_BODY_BYTES;
use helmroom_core::skills::{
    AttachedSkillRef, detect_pulled_skill_slugs_from_tool_frame, render_skills_prompt_section,
    skills_fingerprint,
};
use helmroom_core::state::{WorkerState, WorkerTransition};
use helmroom_core::types::{
    AgentRunStatus, ChatAttachment, ChatMessage, ChatRelation, Event, InboxKind, Mission,
    MissionId, PromptCacheTelemetry, QueuedTurnKind, QueuedTurnSummary, SandboxRunNote, TokenUsage,
    UsageBucket, Worker, WorkerDefaults, WorkerId, WorkspaceId,
};
use helmroom_store::{
    AccountProbeUpdate, CaptainStore, ChangedSharedFile, NewAgentRun, PersistentAgentRun,
    RunDiskChanges, RunDiskSnapshot, existing_run_files,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};

use crate::events::{EventBus, Frame};
use crate::live_probe::LiveUsageRefresher;
use crate::run_paths::ObservedPaths;
use crate::sandbox::SandboxManager;
use crate::stdout_frame::StdoutLines;

#[path = "supervisor_sandbox.rs"]
mod sandbox_seam;
use sandbox_seam::{RemoteRun, launch_harness};

const CURRENT_BRIEFING_VERSION: i64 = 14;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WorkerReplyDestination {
    Human,
    Internal,
    Agent {
        mission_id: MissionId,
        worker_id: Option<WorkerId>,
        name: String,
        relation: ChatRelation,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeMode {
    Live,
    SimulatedDemo,
}

impl RuntimeMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::SimulatedDemo => "simulated-demo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrewReportKind {
    ExplicitMessage,
    TurnCompleted,
    Failed,
}

#[derive(Debug, Clone)]
struct PendingCrewReport {
    worker_id: String,
    worker_name: String,
    kind: CrewReportKind,
    detail: String,
    queued_at: Timestamp,
}

#[derive(Debug)]
struct PendingCaptainWake {
    changed: Arc<Notify>,
    entries: Vec<PendingCrewReport>,
    started_at: std::time::Instant,
    last_updated_at: std::time::Instant,
}

#[derive(Debug, Clone)]
struct ActiveWorkerTask {
    workspace_id: WorkspaceId,
    last_activity_at: Arc<AtomicI64>,
    pid: Arc<AtomicU32>,
}

struct ActiveTaskGuard {
    tasks: Arc<Mutex<HashMap<WorkerId, ActiveWorkerTask>>>,
    worker_id: WorkerId,
    pid_atom: Arc<AtomicU32>,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        let mut guard = self.tasks.lock();
        // why: only remove the active_worker_tasks entry if it still belongs to this task's pid_atom so a finishing turn cannot erase a newly started turn's tracking record
        if guard
            .get(&self.worker_id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.pid, &self.pid_atom))
        {
            guard.remove(&self.worker_id);
        }
    }
}

#[derive(Debug, Clone)]
pub struct QueuedInboxItem {
    pub id: String,
    pub kind: QueuedTurnKind,
    pub sender: String,
    pub body: String,
    pub reply_dest: WorkerReplyDestination,
    pub queued_at: Timestamp,
    pub dedupe_key: Option<String>,
    pub report_kind: Option<CrewReportKind>,
}

#[derive(Debug, Default)]
struct AgentInbox {
    items: Vec<QueuedInboxItem>,
    draining: bool,
}

#[derive(Debug)]
pub struct CoalescedBatch {
    pub prompt: String,
    pub reply_dest: WorkerReplyDestination,
    pub allow_silent: bool,
    /// The agent's stop count when this batch left the queue.
    stop_epoch: u64,
}

struct InboxDrainerGuard {
    inboxes: Arc<Mutex<HashMap<String, AgentInbox>>>,
    key: String,
    released: bool,
}

impl InboxDrainerGuard {
    fn release(&mut self) {
        self.released = true;
    }
}

impl Drop for InboxDrainerGuard {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        let mut guard = self.inboxes.lock();
        if let Some(inbox) = guard.get_mut(&self.key) {
            inbox.draining = false;
            if inbox.items.is_empty() {
                guard.remove(&self.key);
            }
        }
    }
}

const MAX_CONSECUTIVE_PEER_CAPTAIN_WAKES: u32 = 6;
const PROVIDER_PROBE_TTL: Duration = Duration::from_secs(30);

pub struct Supervisor {
    store: Arc<CaptainStore>,
    mode: RuntimeMode,
    daemon_url: String,
    events_tx: EventBus,
    usage_refresher: Arc<LiveUsageRefresher>,
    provider_probe_cache: Mutex<Option<(Instant, Vec<ProviderStatus>)>>,
    /// When each provider's CLI was last found for a workspace, so sending a message does not search PATH again.
    cli_found_at: Mutex<HashMap<(WorkspaceId, ProviderPlan), Instant>>,
    running_pids: Mutex<HashMap<WorkerId, u32>>,
    captain_pids: Mutex<HashMap<MissionId, u32>>,
    active_worker_tasks: Arc<Mutex<HashMap<WorkerId, ActiveWorkerTask>>>,
    run_states: Mutex<HashMap<String, AgentRunStatus>>,
    run_revision: AtomicU64,
    agent_inboxes: Arc<Mutex<HashMap<String, AgentInbox>>>,
    inbox_seq: AtomicU64,
    pending_crew_reports: Mutex<HashMap<MissionId, PendingCaptainWake>>,
    peer_wake_streaks: Mutex<HashMap<(MissionId, MissionId), u32>>,
    worker_explicit_reported: Mutex<HashSet<WorkerId>>,
    agent_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Counts stops per agent, so a turn that was already taken off the queue can tell it was stopped before it started.
    stop_epochs: Mutex<HashMap<String, u64>>,
    last_skills_fingerprints: Mutex<HashMap<String, String>>,
    active_worker_slots: Arc<Mutex<usize>>,
    slot_notify: Arc<Notify>,
    published: Mutex<HashMap<WorkspaceId, i64>>,
    bg_queued_timeout_secs: AtomicU64,
    bg_idle_timeout_secs: AtomicU64,
    post_result_grace_secs: AtomicU64,
    post_end_turn_grace_secs: AtomicU64,
    /// Shared with the HTTP layer so all mission teardown paths stop their shells.
    pub(crate) terminals: Arc<crate::terminal::TerminalManager>,
    /// Set once at startup. Unset, or with no profile configured, every turn runs on this machine.
    sandbox_manager: std::sync::OnceLock<Arc<SandboxManager>>,
    /// Turns that currently run inside a sandbox VM, by run id, so a stop can reach them.
    sandbox_runs: Arc<Mutex<HashMap<String, Arc<RemoteRun>>>>,
    /// Where each sandboxed agent's turn is, or how its VM last failed to start, by run state key.
    // why: every status of an agent is written through `set_run_state`, which copies this in, so no caller has to know about sandboxes
    sandbox_notes: Mutex<HashMap<String, SandboxRunNote>>,
}

struct WorkerSlotGuard {
    active: Arc<Mutex<usize>>,
    notify: Arc<Notify>,
}

impl Drop for WorkerSlotGuard {
    fn drop(&mut self) {
        {
            let mut guard = self.active.lock();
            *guard = guard.saturating_sub(1);
        }
        self.notify.notify_waiters();
    }
}

impl std::fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Supervisor")
            .field("mode", &self.mode)
            .field("daemon_url", &self.daemon_url)
            .finish()
    }
}

impl Supervisor {
    #[must_use]
    pub fn new(store: Arc<CaptainStore>, mode: RuntimeMode, daemon_url: String) -> Self {
        let events_tx = EventBus::new(broadcast::channel(512).0);
        let initial_seq = store
            .max_event_seq(&WorkspaceId::default_workspace())
            .unwrap_or(0);
        let usage_refresher = Arc::new(LiveUsageRefresher::with_bus(
            Arc::clone(&store),
            events_tx.clone(),
        ));
        Self {
            store,
            mode,
            daemon_url,
            events_tx,
            usage_refresher,
            provider_probe_cache: Mutex::new(None),
            cli_found_at: Mutex::new(HashMap::new()),
            running_pids: Mutex::new(HashMap::new()),
            captain_pids: Mutex::new(HashMap::new()),
            active_worker_tasks: Arc::new(Mutex::new(HashMap::new())),
            run_states: Mutex::new(HashMap::new()),
            run_revision: AtomicU64::new(0),
            agent_inboxes: Arc::new(Mutex::new(HashMap::new())),
            inbox_seq: AtomicU64::new(1),
            pending_crew_reports: Mutex::new(HashMap::new()),
            peer_wake_streaks: Mutex::new(HashMap::new()),
            worker_explicit_reported: Mutex::new(HashSet::new()),
            agent_locks: Mutex::new(HashMap::new()),
            stop_epochs: Mutex::new(HashMap::new()),
            last_skills_fingerprints: Mutex::new(HashMap::new()),
            active_worker_slots: Arc::new(Mutex::new(0)),
            slot_notify: Arc::new(Notify::new()),
            published: Mutex::new(HashMap::from([(
                WorkspaceId::default_workspace(),
                initial_seq,
            )])),
            terminals: Arc::default(),
            sandbox_manager: std::sync::OnceLock::new(),
            sandbox_runs: Arc::new(Mutex::new(HashMap::new())),
            sandbox_notes: Mutex::new(HashMap::new()),
            bg_queued_timeout_secs: AtomicU64::new(
                env_var_compat(
                    "HELMROOM_BG_IDLE_TIMEOUT_QUEUED_SECS",
                    "CAPTAIN_BG_IDLE_TIMEOUT_QUEUED_SECS",
                )
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v >= 1)
                .unwrap_or(180),
            ),
            bg_idle_timeout_secs: AtomicU64::new(
                env_var_compat(
                    "HELMROOM_BG_IDLE_TIMEOUT_SECS",
                    "CAPTAIN_BG_IDLE_TIMEOUT_SECS",
                )
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v >= 1)
                .unwrap_or(600),
            ),
            post_result_grace_secs: AtomicU64::new(
                env_var_compat(
                    "HELMROOM_POST_RESULT_GRACE_SECS",
                    "CAPTAIN_POST_RESULT_GRACE_SECS",
                )
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v >= 1)
                .unwrap_or(5),
            ),
            post_end_turn_grace_secs: AtomicU64::new(
                env_var_compat(
                    "HELMROOM_POST_END_TURN_GRACE_SECS",
                    "CAPTAIN_POST_END_TURN_GRACE_SECS",
                )
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|&v| v >= 1)
                .unwrap_or(25),
            ),
        }
    }

    pub fn set_bg_idle_timeouts(&self, queued_secs: u64, idle_secs: u64) {
        self.bg_queued_timeout_secs
            .store(queued_secs.max(1), Ordering::Relaxed);
        self.bg_idle_timeout_secs
            .store(idle_secs.max(1), Ordering::Relaxed);
    }

    pub fn set_post_turn_grace_secs(&self, result_grace_secs: u64, end_turn_grace_secs: u64) {
        self.post_result_grace_secs
            .store(result_grace_secs.max(1), Ordering::Relaxed);
        self.post_end_turn_grace_secs
            .store(end_turn_grace_secs.max(1), Ordering::Relaxed);
    }

    #[allow(clippy::too_many_lines)]
    pub fn recover_runs_on_startup(self: &Arc<Self>) -> usize {
        if self.mode != RuntimeMode::Live {
            return 0;
        }
        let unfinished = self.store.list_unfinished_agent_runs().unwrap_or_default();
        let mut running_runs = Vec::new();
        let mut queued_runs = Vec::new();
        for run in unfinished {
            if run.status == "running" {
                running_runs.push(run);
            } else if run.status == "queued" {
                queued_runs.push(run);
            }
        }
        running_runs.sort_by(|a, b| {
            b.started_at
                .map_or(0, Timestamp::unix_secs)
                .cmp(&a.started_at.map_or(0, Timestamp::unix_secs))
        });

        let mut adopted_agents: HashMap<String, u32> = HashMap::new();
        let mut interrupted_agents: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut recovered = 0usize;
        for run in running_runs {
            let sys = Principal::operator(run.workspace_id.clone(), "system:supervisor");
            if self.store.get_mission(&sys, &run.mission_id).is_err() {
                let _ = self.store.finish_agent_run(&run.id, "cancelled");
                cleanup_run_files(
                    Path::new(&run.stdout_path),
                    Path::new(&run.stderr_path),
                    Path::new(&run.exit_path),
                );
                continue;
            }
            if let Some(ref wid) = run.worker_id {
                match self.store.get_worker(&sys, wid) {
                    Ok(w) if !w.state.is_terminal() => {}
                    _ => {
                        let _ = self.store.finish_agent_run(&run.id, "cancelled");
                        cleanup_run_files(
                            Path::new(&run.stdout_path),
                            Path::new(&run.stderr_path),
                            Path::new(&run.exit_path),
                        );
                        continue;
                    }
                }
            }
            let agent_key = run_state_key(&run.mission_id, run.worker_id.as_ref());
            if let Some(&adopted_pid) = adopted_agents.get(&agent_key) {
                // why: prevent adopting or respawning a second concurrent run when this agent already has an active adopted turn
                let _ = self.store.finish_agent_run(&run.id, "cancelled");
                cleanup_run_files(
                    Path::new(&run.stdout_path),
                    Path::new(&run.stderr_path),
                    Path::new(&run.exit_path),
                );
                if let Some(stray_pid) = run.pid
                    && stray_pid > 0
                    && stray_pid != adopted_pid
                    && is_os_pid_or_group_alive(stray_pid)
                {
                    tokio::spawn(async move {
                        kill_process_tree(stray_pid, true).await;
                    });
                }
                continue;
            }
            let (reply_dest, allow_silent) = decode_run_reply_dest(&run.reply_dest_json);
            let has_exit = !run.exit_path.is_empty() && Path::new(&run.exit_path).is_file();
            let pid_alive = run.pid.is_some_and(is_os_pid_or_group_alive);
            if has_exit || pid_alive {
                adopted_agents.insert(agent_key, run.pid.unwrap_or(0));
                self.spawn_reattached_run_task(run, reply_dest, allow_silent);
            } else {
                let _ = self.store.finish_agent_run(&run.id, "interrupted");
                cleanup_run_files(
                    Path::new(&run.stdout_path),
                    Path::new(&run.stderr_path),
                    Path::new(&run.exit_path),
                );
                if interrupted_agents.insert(agent_key) {
                    self.spawn_interrupted_recovery_task(run, reply_dest, allow_silent);
                }
            }
            recovered += 1;
        }

        for run in queued_runs {
            let _ = self.store.finish_agent_run(&run.id, "superseded");
            let sys = Principal::operator(run.workspace_id.clone(), "system:supervisor");
            if self.store.get_mission(&sys, &run.mission_id).is_err() {
                continue;
            }
            if let Some(ref wid) = run.worker_id {
                match self.store.get_worker(&sys, wid) {
                    Ok(w) if !w.state.is_terminal() => {}
                    _ => continue,
                }
            } else if run.steer_message.is_none() {
                continue;
            }
            let agent_key = run_state_key(&run.mission_id, run.worker_id.as_ref());
            let (reply_dest, allow_silent) = decode_run_reply_dest(&run.reply_dest_json);
            if adopted_agents.contains_key(&agent_key) {
                // why: queue pending steer messages behind the adopted live turn's held turn_lock without clobbering active_worker_tasks or spawning a duplicate start
                if let Some(msg) = run.steer_message {
                    let kind = match reply_dest {
                        WorkerReplyDestination::Human if allow_silent => {
                            QueuedTurnKind::PeerMessage
                        }
                        WorkerReplyDestination::Human => QueuedTurnKind::Human,
                        WorkerReplyDestination::Agent { .. } => QueuedTurnKind::PeerMessage,
                        WorkerReplyDestination::Internal => QueuedTurnKind::CrewReport,
                    };
                    if let Some(wid) = run.worker_id {
                        self.enqueue_worker_turn(
                            run.workspace_id,
                            run.mission_id,
                            wid,
                            kind,
                            "Queued".to_string(),
                            msg,
                            reply_dest,
                        );
                    } else {
                        self.enqueue_captain_turn(
                            run.workspace_id,
                            run.mission_id,
                            kind,
                            "Queued".to_string(),
                            msg,
                            reply_dest,
                            None,
                            None,
                        );
                    }
                    recovered += 1;
                }
                continue;
            }
            if interrupted_agents.contains(&agent_key) && run.steer_message.is_none() {
                continue;
            }
            self.spawn_queued_redispatch_task(run, reply_dest, allow_silent);
            recovered += 1;
        }

        recovered + self.reconcile_orphaned_workers(true)
    }

    #[allow(clippy::too_many_lines)]
    fn spawn_reattached_run_task(
        self: &Arc<Self>,
        run: PersistentAgentRun,
        reply_dest: WorkerReplyDestination,
        allow_silent: bool,
    ) {
        let now = SystemClock.now();
        let started_ts = run.started_at.unwrap_or(now);
        let pid_val = run.pid.unwrap_or(0);
        let pid_atom = Arc::new(AtomicU32::new(pid_val));
        let activity_atom = Arc::new(AtomicI64::new(now.unix_secs()));
        // why: acquire the per-agent turn_lock synchronously before spawning so queued redispatches or incoming HTTP messages can never beat the adopted live PID to the lock and spawn a duplicate process
        let turn_lock = self.agent_turn_lock(&run.mission_id, run.worker_id.as_ref());
        let prelocked_turn_guard = Arc::clone(&turn_lock).try_lock_owned().ok();
        let slot_guard = if let Some(ref wid) = run.worker_id {
            self.active_worker_tasks.lock().insert(
                wid.clone(),
                ActiveWorkerTask {
                    workspace_id: run.workspace_id.clone(),
                    last_activity_at: Arc::clone(&activity_atom),
                    pid: Arc::clone(&pid_atom),
                },
            );
            if pid_val > 0 {
                self.running_pids.lock().insert(wid.clone(), pid_val);
            }
            {
                let mut slots = self.active_worker_slots.lock();
                *slots += 1;
            }
            Some(WorkerSlotGuard {
                active: Arc::clone(&self.active_worker_slots),
                notify: Arc::clone(&self.slot_notify),
            })
        } else {
            if pid_val > 0 {
                self.captain_pids
                    .lock()
                    .insert(run.mission_id.clone(), pid_val);
            }
            None
        };
        self.set_run_state(
            &run.workspace_id,
            &run.mission_id,
            run.worker_id.as_ref(),
            AgentRunStatus {
                phase: "thinking".to_string(),
                detail: "Reattached after daemon restart...".to_string(),
                provider: run.provider,
                model: run.model.clone(),
                session_active: run.had_session,
                updated_at: now,
                started_at: Some(started_ts),
                pid: (pid_val > 0).then_some(pid_val),
                last_activity_at: Some(now),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: (pid_val > 0).then_some(true),
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            },
        );
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let _slot_guard = slot_guard;
            let _task_guard = run.worker_id.as_ref().map(|wid| ActiveTaskGuard {
                tasks: Arc::clone(&sup.active_worker_tasks),
                worker_id: wid.clone(),
                pid_atom: Arc::clone(&pid_atom),
            });
            let _turn_guard = match prelocked_turn_guard {
                Some(guard) => guard,
                None => turn_lock.lock_owned().await,
            };

            let stdout_path = PathBuf::from(&run.stdout_path);
            let stderr_path = PathBuf::from(&run.stderr_path);
            let exit_path = PathBuf::from(&run.exit_path);
            let workdir = PathBuf::from(&run.workdir);
            let mut state_target = RunStateTarget {
                sup: &sup,
                workspace_id: &run.workspace_id,
                mission_id: &run.mission_id,
                worker_id: run.worker_id.as_ref(),
                provider: run.provider,
                model: &run.model,
                session_active: run.had_session,
                started_at: started_ts,
                pid_atom: Arc::clone(&pid_atom),
                last_activity_at: Arc::clone(&activity_atom),
            };
            let pid_slot = run.worker_id.as_ref().map(|wid| (&sup.running_pids, wid));
            let tail_res = tail_detached_harness(
                &run.id,
                None,
                pid_val,
                &stdout_path,
                &stderr_path,
                &exit_path,
                &workdir,
                run.provider,
                None,
                pid_slot,
                &mut state_target,
            )
            .await;
            if run.worker_id.is_none() {
                sup.captain_pids.lock().remove(&run.mission_id);
            }
            cleanup_run_files(&stdout_path, &stderr_path, &exit_path);
            if sup.store.is_agent_run_cancelled(&run.id) {
                return;
            }
            match tail_res {
                DetachedTailOutcome::Exited(outcome) => {
                    if let Some(wid) = run.worker_id {
                        sup.finalize_worker_turn(
                            run.workspace_id,
                            run.mission_id,
                            &wid,
                            run.actor_name,
                            run.provider,
                            run.model,
                            &run.program,
                            run.had_session,
                            &reply_dest,
                            &outcome,
                            &run.id,
                        );
                    } else {
                        sup.finalize_captain_turn(
                            run.workspace_id,
                            &run.mission_id,
                            &run.actor_name,
                            run.provider,
                            run.model,
                            &run.program,
                            run.had_session,
                            &reply_dest,
                            allow_silent,
                            &outcome,
                            &run.id,
                        );
                    }
                }
                DetachedTailOutcome::ProcessLost => {
                    let _ = sup.store.finish_agent_run(&run.id, "interrupted");
                    drop(_turn_guard);
                    drop(_task_guard);
                    drop(_slot_guard);
                    sup.spawn_interrupted_recovery_task(run, reply_dest, allow_silent);
                }
            }
        });
    }

    fn spawn_interrupted_recovery_task(
        self: &Arc<Self>,
        run: PersistentAgentRun,
        reply_dest: WorkerReplyDestination,
        allow_silent: bool,
    ) {
        let now = SystemClock.now();
        if let Some(ref wid) = run.worker_id {
            self.active_worker_tasks
                .lock()
                .entry(wid.clone())
                .or_insert_with(|| ActiveWorkerTask {
                    workspace_id: run.workspace_id.clone(),
                    last_activity_at: Arc::new(AtomicI64::new(now.unix_secs())),
                    pid: Arc::new(AtomicU32::new(0)),
                });
        }
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            if let Some(stale_pid) = run.pid
                && stale_pid > 0
                && is_os_pid_or_group_alive(stale_pid)
            {
                // why: ensure any surviving child in the previous process group exits before launching a recovery turn on the same thread
                kill_process_tree(stale_pid, true).await;
            }
            let sys = Principal::operator(run.workspace_id.clone(), "system:supervisor");
            let Ok(mission) = sup.store.get_mission(&sys, &run.mission_id) else {
                if let Some(ref wid) = run.worker_id {
                    sup.active_worker_tasks.lock().remove(wid);
                }
                return;
            };
            if let Some(ref wid) = run.worker_id {
                let Ok(worker) = sup.store.get_worker(&sys, wid) else {
                    sup.active_worker_tasks.lock().remove(wid);
                    return;
                };
                if worker.state.is_terminal() {
                    sup.active_worker_tasks.lock().remove(wid);
                    return;
                }
                if sup
                    .preflight_live_chat(&run.workspace_id, worker.provider)
                    .is_ok()
                {
                    let res = if worker.session_id.is_some() {
                        sup.steer_worker_execution_with_dest(
                            &sys,
                            &worker,
                            "Your previous turn was interrupted unexpectedly (process stopped). Continue from where you left off and finish the task.",
                            reply_dest,
                        )
                        .await
                        .map(|_| ())
                    } else if let Some(ref msg) = run.steer_message {
                        sup.steer_worker_execution_with_dest(&sys, &worker, msg, reply_dest)
                            .await
                            .map(|_| ())
                    } else {
                        sup.dispatch_existing_worker_start(&sys, &mission, &worker, reply_dest)
                    };
                    if res.is_ok() {
                        return;
                    }
                }
                sup.active_worker_tasks.lock().remove(wid);
                let note = "Interrupted after crash - message to resume";
                if worker.state == WorkerState::Running {
                    let _ = sup.store.transition_worker(
                        &sys,
                        wid,
                        WorkerTransition::FinishWork,
                        Some(note),
                    );
                }
                let _ = sup.store.update_worker_session_and_log(
                    &run.workspace_id,
                    wid,
                    None,
                    Some(note),
                    Some(note),
                );
                sup.set_run_state(
                    &run.workspace_id,
                    &run.mission_id,
                    Some(wid),
                    AgentRunStatus::idle(
                        worker.provider,
                        &worker.model,
                        worker.session_id.is_some(),
                        SystemClock.now(),
                    ),
                );
                sup.publish_latest_events(&sys, 0);
            } else if let Some(ref msg) = run.steer_message
                && sup
                    .preflight_live_chat(&run.workspace_id, mission.captain_provider)
                    .is_ok()
            {
                let _ = sup
                    .reply_to_captain_routed(&sys, &mission, msg, reply_dest, allow_silent)
                    .await;
            }
        });
    }

    fn spawn_queued_redispatch_task(
        self: &Arc<Self>,
        run: PersistentAgentRun,
        reply_dest: WorkerReplyDestination,
        allow_silent: bool,
    ) {
        let now = SystemClock.now();
        if let Some(ref wid) = run.worker_id {
            self.active_worker_tasks
                .lock()
                .entry(wid.clone())
                .or_insert_with(|| ActiveWorkerTask {
                    workspace_id: run.workspace_id.clone(),
                    last_activity_at: Arc::new(AtomicI64::new(now.unix_secs())),
                    pid: Arc::new(AtomicU32::new(0)),
                });
        }
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let sys = Principal::operator(run.workspace_id.clone(), "system:supervisor");
            let Ok(mission) = sup.store.get_mission(&sys, &run.mission_id) else {
                if let Some(ref wid) = run.worker_id {
                    sup.active_worker_tasks.lock().remove(wid);
                }
                return;
            };
            if let Some(ref wid) = run.worker_id {
                let Ok(worker) = sup.store.get_worker(&sys, wid) else {
                    sup.active_worker_tasks.lock().remove(wid);
                    return;
                };
                if worker.state.is_terminal() {
                    sup.active_worker_tasks.lock().remove(wid);
                    return;
                }
                let res = if let Some(ref msg) = run.steer_message {
                    sup.steer_worker_execution_with_dest(&sys, &worker, msg, reply_dest)
                        .await
                        .map(|_| ())
                } else {
                    sup.dispatch_existing_worker_start(&sys, &mission, &worker, reply_dest)
                };
                if res.is_err() {
                    sup.active_worker_tasks.lock().remove(wid);
                    let note = "Queued turn paused after restart - message to resume";
                    if worker.state == WorkerState::Running {
                        let _ = sup.store.transition_worker(
                            &sys,
                            wid,
                            WorkerTransition::FinishWork,
                            Some(note),
                        );
                    }
                    sup.publish_latest_events(&sys, 0);
                }
            } else if let Some(ref msg) = run.steer_message {
                let _ = sup
                    .reply_to_captain_routed(&sys, &mission, msg, reply_dest, allow_silent)
                    .await;
            }
        });
    }

    fn dispatch_existing_worker_start(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: &Worker,
        reply_dest: WorkerReplyDestination,
    ) -> Result<(), CaptainError> {
        self.preflight_live_chat(&worker.workspace_id, worker.provider)?;
        let shared_dir = self.store.shared_workspace_dir(&worker.mission_id);
        let _ = std::fs::create_dir_all(&shared_dir);
        if worker.state == WorkerState::Queued {
            let _ = self.store.transition_worker(
                principal,
                &worker.id,
                WorkerTransition::Start,
                Some(&format!("active on {}", worker.provider.display_name())),
            );
        }
        let system_principal =
            Principal::operator(worker.workspace_id.clone(), "system:supervisor");
        let (_, worker_token) = self.store.mint_token(
            &system_principal,
            &format!("worker-{}", worker.id.as_str()),
            ActorType::Worker,
            &format!("worker:{}", worker.id.as_str()),
            Some(&worker.mission_id),
            Some(&worker.id),
            Scope::worker_scopes(),
            Some(8 * 3600),
        )?;
        let parent_name = worker
            .parent_worker_id
            .as_ref()
            .and_then(|pid| self.store.get_worker(principal, pid).ok())
            .map(|pw| pw.name);
        let sys_prompt =
            self.render_node_system_prompt(mission, Some(worker), parent_name.as_deref(), None);
        let cmd_spec = build_start_command_with_system(
            worker.provider,
            &worker.model,
            worker.reasoning_effort,
            Some(&sys_prompt),
            &worker.prompt,
        );
        let account_exec = crate::live_probe::resolve_account_execution(
            &self.store,
            &worker.workspace_id,
            worker.provider,
            worker.account_id.as_ref(),
        );
        self.spawn_harness_task(
            worker.workspace_id.clone(),
            worker.mission_id.clone(),
            worker.id.clone(),
            worker.name.clone(),
            worker.provider,
            worker.model.clone(),
            false,
            None,
            shared_dir,
            cmd_spec.program,
            cmd_spec.args,
            None,
            worker_token,
            account_exec,
            reply_dest,
        );
        Ok(())
    }

    pub fn reconcile_orphaned_workers(self: &Arc<Self>, on_startup: bool) -> usize {
        if self.mode != RuntimeMode::Live {
            return 0;
        }
        let now_secs = SystemClock.now().unix_secs();
        let cutoff = if on_startup {
            i64::MAX
        } else {
            now_secs.saturating_sub(10)
        };
        let Ok(inflight) = self.store.inflight_worker_ids(cutoff) else {
            return 0;
        };
        let mut recovered = 0usize;
        let mut touched_workspaces: HashMap<WorkspaceId, ()> = HashMap::new();
        for (workspace, id) in inflight {
            if self.active_worker_tasks.lock().contains_key(&id) {
                continue;
            }
            let sys = Principal::operator(workspace, "system:supervisor");
            let Ok(w) = self.store.get_worker(&sys, &id) else {
                continue;
            };
            if w.updated_at.unix_secs() > cutoff
                || !matches!(w.state, WorkerState::Queued | WorkerState::Running)
                || self.active_worker_tasks.lock().contains_key(&id)
            {
                continue;
            }
            let has_session = w
                .session_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            let (transition, reason, detail) = if w.state == WorkerState::Running && has_session {
                (
                    WorkerTransition::FinishWork,
                    "Recovered after interruption (process stopped) - message to resume",
                    "Interrupted (process stopped)",
                )
            } else {
                (
                    WorkerTransition::Fail,
                    "Process lost during crash or daemon restart",
                    "Process lost (daemon restarted)",
                )
            };
            if self
                .store
                .transition_worker(&sys, &w.id, transition, Some(reason))
                .is_ok()
            {
                let _ = self.store.update_worker_session_and_log(
                    &w.workspace_id,
                    &w.id,
                    None,
                    Some(reason),
                    Some(reason),
                );
                self.set_run_state(
                    &w.workspace_id,
                    &w.mission_id,
                    Some(&w.id),
                    AgentRunStatus {
                        phase: "error".to_string(),
                        detail: detail.to_string(),
                        provider: w.provider,
                        model: w.model.clone(),
                        session_active: has_session,
                        updated_at: SystemClock.now(),
                        started_at: None,
                        pid: None,
                        last_activity_at: None,
                        queued_turns: 0,
                        queued_human_turns: 0,
                        queued_auto_turns: 0,
                        queued_items: Vec::new(),
                        waiting_on_background: false,
                        last_output_preview: None,
                        pid_alive: None,
                        cache_ttl_secs: None,
                        cache_touched_at: None,
                        last_turn_cache_read_tokens: 0,
                        last_turn_cache_write_tokens: 0,
                        last_turn_input_tokens: 0,
                        sandbox: None,
                    },
                );
                // why: after a restart this would start a model turn in every Captain that had a crewmate running
                if transition == WorkerTransition::Fail && !on_startup {
                    self.report_worker_failure(
                        &w.workspace_id,
                        &w.mission_id,
                        &w.id,
                        &w.name,
                        reason,
                    );
                }
                touched_workspaces.insert(w.workspace_id, ());
                recovered += 1;
            }
        }
        for ws in touched_workspaces.into_keys() {
            let sys = Principal::operator(ws, "system:supervisor");
            self.publish_latest_events(&sys, 0);
        }
        recovered
    }

    pub fn start_process_watchdog(self: &Arc<Self>) {
        if self.mode != RuntimeMode::Live {
            return;
        }
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let stall_secs =
                env_var_compat("HELMROOM_WORKER_STALL_SECS", "CAPTAIN_WORKER_STALL_SECS")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .filter(|&v| v >= 30)
                    .unwrap_or(1200);
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                sup.stop_unowned_runs().await;
                off_the_async_path(|| sup.reconcile_orphaned_workers(false));
                let now_secs = SystemClock.now().unix_secs();
                let snapshot: Vec<(WorkerId, ActiveWorkerTask)> = {
                    let guard = sup.active_worker_tasks.lock();
                    guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                };
                for (wid, task) in snapshot {
                    let pid = task.pid.load(Ordering::Acquire);
                    if pid == 0 {
                        continue;
                    }
                    let silent_secs =
                        now_secs.saturating_sub(task.last_activity_at.load(Ordering::Acquire));
                    if !is_os_pid_or_group_alive(pid) && silent_secs >= 10 {
                        kill_process_tree(pid, true).await;
                        let _ = sup.running_pids.lock().remove(&wid);
                        let _ = sup
                            .store
                            .cancel_agent_runs_for_workers(std::slice::from_ref(&wid));
                        let sys =
                            Principal::operator(task.workspace_id.clone(), "system:supervisor");
                        if let Ok(updated) = sup.store.transition_worker(
                            &sys,
                            &wid,
                            WorkerTransition::Fail,
                            Some("Subprocess exited unexpectedly"),
                        ) {
                            sup.report_worker_failure(
                                &updated.workspace_id,
                                &updated.mission_id,
                                &updated.id,
                                &updated.name,
                                "Subprocess exited unexpectedly",
                            );
                            sup.set_run_state(
                                &updated.workspace_id,
                                &updated.mission_id,
                                Some(&updated.id),
                                AgentRunStatus {
                                    phase: "error".to_string(),
                                    detail: "Subprocess exited unexpectedly".to_string(),
                                    provider: updated.provider,
                                    model: updated.model,
                                    session_active: updated.session_id.is_some(),
                                    updated_at: SystemClock.now(),
                                    started_at: None,
                                    pid: None,
                                    last_activity_at: None,
                                    queued_turns: 0,
                                    queued_human_turns: 0,
                                    queued_auto_turns: 0,
                                    queued_items: Vec::new(),
                                    waiting_on_background: false,
                                    last_output_preview: None,
                                    pid_alive: Some(false),
                                    cache_ttl_secs: None,
                                    cache_touched_at: None,
                                    last_turn_cache_read_tokens: 0,
                                    last_turn_cache_write_tokens: 0,
                                    last_turn_input_tokens: 0,
                                    sandbox: None,
                                },
                            );
                        }
                        sup.publish_latest_events(&sys, 0);
                    } else if silent_secs >= stall_secs {
                        let mins = stall_secs / 60;
                        let reason = format!("Timed out after {mins}m with no output");
                        kill_process_tree(pid, true).await;
                        let _ = sup.running_pids.lock().remove(&wid);
                        let _ = sup
                            .store
                            .cancel_agent_runs_for_workers(std::slice::from_ref(&wid));
                        let sys =
                            Principal::operator(task.workspace_id.clone(), "system:supervisor");
                        let _ = sup.store.update_worker_session_and_log(
                            &task.workspace_id,
                            &wid,
                            None,
                            Some(&reason),
                            Some(&reason),
                        );
                        if let Ok(updated) = sup.store.transition_worker(
                            &sys,
                            &wid,
                            WorkerTransition::Fail,
                            Some(&reason),
                        ) {
                            sup.report_worker_failure(
                                &updated.workspace_id,
                                &updated.mission_id,
                                &updated.id,
                                &updated.name,
                                &reason,
                            );
                            sup.set_run_state(
                                &updated.workspace_id,
                                &updated.mission_id,
                                Some(&updated.id),
                                AgentRunStatus {
                                    phase: "error".to_string(),
                                    detail: reason,
                                    provider: updated.provider,
                                    model: updated.model,
                                    session_active: updated.session_id.is_some(),
                                    updated_at: SystemClock.now(),
                                    started_at: None,
                                    pid: None,
                                    last_activity_at: None,
                                    queued_turns: 0,
                                    queued_human_turns: 0,
                                    queued_auto_turns: 0,
                                    queued_items: Vec::new(),
                                    waiting_on_background: false,
                                    last_output_preview: None,
                                    pid_alive: Some(false),
                                    cache_ttl_secs: None,
                                    cache_touched_at: None,
                                    last_turn_cache_read_tokens: 0,
                                    last_turn_cache_write_tokens: 0,
                                    last_turn_input_tokens: 0,
                                    sandbox: None,
                                },
                            );
                        }
                        sup.publish_latest_events(&sys, 0);
                    }
                }
            }
        });
    }

    fn stop_epoch(&self, key: &str) -> u64 {
        self.stop_epochs.lock().get(key).copied().unwrap_or(0)
    }

    fn bump_stop_epoch(&self, key: &str) {
        // Callers hold the inbox lock while discarding queued turns.
        self.run_revision.fetch_add(1, Ordering::Release);
        *self.stop_epochs.lock().entry(key.to_string()).or_insert(0) += 1;
    }

    /// Records the process of a run, or kills it when the run was stopped while the process was starting.
    async fn track_run_process(&self, run_id: &str, handle: &DetachedRunnerHandle) {
        let _ = self.store.mark_agent_run_running(
            run_id,
            handle.pid,
            &handle.stdout_path.display().to_string(),
            &handle.stderr_path.display().to_string(),
            &handle.exit_path.display().to_string(),
        );
        if self.store.is_agent_run_cancelled(run_id) {
            kill_process_tree(handle.pid, true).await;
            if let Some(remote) = self.sandbox_run(run_id) {
                remote.cancel.cancel();
            }
        }
    }

    /// Tells the parent crewmate, or the Captain, that a crewmate failed.
    fn report_worker_failure(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: &WorkerId,
        worker_name: &str,
        message: &str,
    ) {
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let parent = self
            .store
            .get_worker(&sys, worker_id)
            .ok()
            .and_then(|w| w.parent_worker_id);
        let _ = self.store.post_crewmate_failure_to_parent(
            workspace_id,
            mission_id,
            parent.as_ref(),
            worker_id,
            worker_name,
            message,
        );
        if parent.is_none() {
            self.queue_captain_crew_report(
                workspace_id.clone(),
                mission_id.clone(),
                worker_id.as_str().to_string(),
                worker_name.to_string(),
                CrewReportKind::Failed,
                message.to_string(),
            );
        }
    }

    /// Answers messages that were taken off the queue but cannot be delivered.
    // why: the sender would otherwise see their message vanish and the agent stay "starting" forever
    fn report_undeliverable_batch(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker: Option<&Worker>,
        captain: &Mission,
        err: &CaptainError,
    ) {
        let (provider, model, session_active, name, role) = match worker {
            Some(w) => (
                w.provider,
                &w.model,
                w.session_id.is_some(),
                &w.name,
                "worker",
            ),
            None => (
                captain.captain_provider,
                &captain.captain_model,
                captain.captain_session_id.is_some(),
                &captain.captain_name,
                "captain",
            ),
        };
        let worker_id = worker.map(|w| &w.id);
        let msg = format!("Message not delivered: {} {}", err.message, err.hint);
        let mut status = AgentRunStatus::idle(provider, model, session_active, SystemClock.now());
        status.phase = "error".to_string();
        status.detail = truncate_preview(&msg, 72);
        self.set_run_state(workspace_id, mission_id, worker_id, status);
        let _ = self
            .store
            .append_chat_reply(workspace_id, mission_id, worker_id, name, role, &msg);
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        self.publish_latest_events(&sys, 0);
    }

    /// Whether the context this turn ran in was replaced meanwhile, by clearing it or by switching provider or account.
    fn turn_context_replaced(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        provider: ProviderPlan,
        had_session: bool,
    ) -> bool {
        self.node_session(workspace_id, mission_id, worker_id)
            .is_some_and(|(now_on, _, session)| {
                now_on != provider || (had_session && session.is_none())
            })
    }

    fn node_session(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Option<(ProviderPlan, String, Option<String>)> {
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        if let Some(wid) = worker_id {
            let w = self.store.get_worker(&sys, wid).ok()?;
            Some((w.provider, w.model, w.session_id))
        } else {
            let m = self.store.get_mission(&sys, mission_id).ok()?;
            Some((m.captain_provider, m.captain_model, m.captain_session_id))
        }
    }

    /// Kills processes whose agent was stopped, archived or removed without going through the supervisor.
    async fn stop_unowned_runs(&self) {
        let Ok(unowned) = off_the_async_path(|| self.store.unowned_runs()) else {
            return;
        };
        for (mission, worker) in unowned {
            match worker {
                Some(wid) => self.terminate_worker_pids(&mission, &[wid], true).await,
                None => self.terminate_captain(&mission).await,
            }
        }
    }

    async fn terminate_captain(&self, mission_id: &MissionId) {
        self.pending_crew_reports.lock().remove(mission_id);
        let key = run_state_key(mission_id, None);
        {
            let mut inboxes = self.agent_inboxes.lock();
            self.bump_stop_epoch(&key);
            inboxes.remove(&key);
        }
        self.clear_run_state(mission_id, None);
        self.stop_sandbox_runs(mission_id, &[], true).await;
        let mut pids: Vec<u32> = self
            .captain_pids
            .lock()
            .remove(mission_id)
            .filter(|pid| *pid > 0)
            .into_iter()
            .collect();
        for pid in self
            .store
            .cancel_agent_runs_for_captain(mission_id)
            .unwrap_or_default()
        {
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
        for pid in pids {
            kill_process_tree(pid, true).await;
        }
    }

    /// Archives a Captain, tells open consoles and stops everything that still runs under it.
    pub async fn archive_mission_execution(
        self: &Arc<Self>,
        principal: &Principal,
        mission_id: &MissionId,
    ) -> Result<Mission, CaptainError> {
        let archived = self.store.archive_mission(principal, mission_id)?;
        let _ = self.store.append_event(
            &archived.workspace_id,
            Some(&archived.id),
            None,
            principal.actor_type,
            &principal.actor_id,
            // why: the console refreshes its Captain list on this kind
            "mission.updated",
            &format!("Archived Captain {}", archived.captain_name),
        );
        let sys = Principal::operator(archived.workspace_id.clone(), "system:supervisor");
        self.publish_latest_events(&sys, 0);
        let this = Arc::clone(self);
        let mid = mission_id.clone();
        // why: a Captain that archives itself kills its own caller, which drops this request; a detached task still stops the rest of the crew
        let stop = tokio::spawn(async move {
            this.terminals.stop_mission(&mid).await;
            let worker_ids: Vec<WorkerId> = this
                .store
                .list_workers(&sys, Some(&mid))
                .unwrap_or_default()
                .into_iter()
                .map(|w| w.id)
                .collect();
            this.terminate_worker_pids(&mid, &worker_ids, true).await;
            this.terminate_captain(&mid).await;
            if let Some(manager) = this.sandboxes().filter(|manager| manager.has_profiles()) {
                // why: an archived Captain runs nothing, so its VMs would only cost money; its files are already on this machine
                manager.teardown_mission(&sys.workspace_id, &mid).await;
            }
        });
        let _ = stop.await;
        Ok(archived)
    }

    pub fn notify_worker_slot_available(&self) {
        self.slot_notify.notify_waiters();
    }

    /// Hands the supervisor the sandbox manager. Only the first call has an effect.
    pub fn attach_sandboxes(&self, manager: Arc<SandboxManager>) {
        let _ = self.sandbox_manager.set(manager);
    }

    /// The sandbox manager, when one was attached.
    #[must_use]
    pub fn sandboxes(&self) -> Option<&Arc<SandboxManager>> {
        self.sandbox_manager.get()
    }

    fn sandbox_run(&self, run_id: &str) -> Option<Arc<RemoteRun>> {
        self.sandbox_runs.lock().get(run_id).cloned()
    }

    /// Stops what these agents run inside sandbox VMs and waits a bounded time until the commands are gone and their files are back.
    // why: a stop on this machine returns once the process is dead, and a stop in a VM has to mean the same, or late output would mark a stopped agent as busy again; with no sandboxed turn running this returns at once
    async fn stop_sandbox_runs(
        &self,
        mission_id: &MissionId,
        worker_ids: &[WorkerId],
        with_captain: bool,
    ) {
        let pending: Vec<Arc<RemoteRun>> = {
            let runs = self.sandbox_runs.lock();
            if runs.is_empty() {
                return;
            }
            let mut keys: Vec<String> = worker_ids
                .iter()
                .map(|wid| run_state_key(mission_id, Some(wid)))
                .collect();
            if with_captain {
                keys.push(run_state_key(mission_id, None));
            }
            runs.values()
                .filter(|run| keys.contains(&run.state_key))
                .cloned()
                .collect()
        };
        if pending.is_empty() {
            return;
        }
        for run in &pending {
            run.cancel.cancel();
        }
        let _ = tokio::time::timeout(sandbox_seam::REMOTE_STOP_WAIT, async {
            for run in &pending {
                run.done.cancelled().await;
            }
        })
        .await;
    }

    fn agent_turn_lock(
        &self,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> Arc<AsyncMutex<()>> {
        let key = run_state_key(mission_id, worker_id);
        let mut guard = self.agent_locks.lock();
        Arc::clone(
            guard
                .entry(key)
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    fn resolve_max_concurrent_workers(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) -> Option<usize> {
        if let Some(raw) = env_var_compat(
            "HELMROOM_MAX_CONCURRENT_CREWMATES",
            "CAPTAIN_MAX_CONCURRENT_CREWMATES",
        ) {
            let trimmed = raw.trim().to_ascii_lowercase();
            if matches!(trimmed.as_str(), "0" | "unlimited" | "inf" | "infinite") {
                return None;
            }
            if let Ok(parsed) = trimmed.parse::<u32>() {
                let norm = helmroom_core::types::normalize_max_concurrent_workers(parsed);
                return (norm > 0).then_some(norm as usize);
            }
        }
        let configured = self
            .store
            .get_mission_worker_defaults(workspace_id, mission_id)
            .map_or(helmroom_core::types::DEFAULT_MAX_CONCURRENT_WORKERS, |d| {
                d.max_concurrent_workers
            });
        let norm = helmroom_core::types::normalize_max_concurrent_workers(configured);
        (norm > 0).then_some(norm as usize)
    }

    #[allow(clippy::too_many_arguments)]
    async fn acquire_worker_slot(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: &WorkerId,
        provider: ProviderPlan,
        model: &str,
        had_session: bool,
        stopped: &(dyn Fn() -> bool + Send + Sync),
    ) -> Option<WorkerSlotGuard> {
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let queued_at = SystemClock.now();
        let mut last_detail = String::new();
        loop {
            if stopped() {
                return None;
            }
            match self.store.get_worker(&sys, worker_id) {
                Ok(w) if w.state.is_terminal() => return None,
                Err(_) => return None,
                Ok(_) => {}
            }

            let notified = self.slot_notify.notified();
            let max_slots = self.resolve_max_concurrent_workers(workspace_id, mission_id);
            let ram = read_host_ram_mb();
            let wait_reason: Option<String> = {
                let mut cur = self.active_worker_slots.lock();
                match max_slots {
                    None => {
                        *cur += 1;
                        return Some(WorkerSlotGuard {
                            active: Arc::clone(&self.active_worker_slots),
                            notify: Arc::clone(&self.slot_notify),
                        });
                    }
                    Some(limit) => {
                        if *cur >= 1
                            && let Some((avail_mb, total_mb)) = ram
                            && avail_mb < min_free_ram_mb(total_mb)
                        {
                            let gb_whole = avail_mb / 1024;
                            let gb_tenth = ((avail_mb % 1024) * 10) / 1024;
                            Some(format!("Paused (low RAM: {gb_whole}.{gb_tenth} GB free)"))
                        } else if *cur < limit {
                            *cur += 1;
                            return Some(WorkerSlotGuard {
                                active: Arc::clone(&self.active_worker_slots),
                                notify: Arc::clone(&self.slot_notify),
                            });
                        } else {
                            Some(format!("Queued ({}/{limit} active)", *cur))
                        }
                    }
                }
            };

            if let Some(detail) = wait_reason
                && detail != last_detail
            {
                last_detail.clone_from(&detail);
                self.set_run_state(
                    workspace_id,
                    mission_id,
                    Some(worker_id),
                    AgentRunStatus {
                        phase: "queued".to_string(),
                        detail,
                        provider,
                        model: model.to_string(),
                        session_active: had_session,
                        updated_at: SystemClock.now(),
                        started_at: Some(queued_at),
                        pid: None,
                        last_activity_at: Some(queued_at),
                        queued_turns: 0,
                        queued_human_turns: 0,
                        queued_auto_turns: 0,
                        queued_items: Vec::new(),
                        waiting_on_background: false,
                        last_output_preview: None,
                        pid_alive: None,
                        cache_ttl_secs: None,
                        cache_touched_at: None,
                        last_turn_cache_read_tokens: 0,
                        last_turn_cache_write_tokens: 0,
                        last_turn_input_tokens: 0,
                        sandbox: None,
                    },
                );
            }

            tokio::select! {
                () = notified => {}
                () = tokio::time::sleep(std::time::Duration::from_millis(1200)) => {}
            }
        }
    }

    pub fn set_run_state(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        mut status: AgentRunStatus,
    ) {
        let key = run_state_key(mission_id, worker_id);
        let (total, human, auto, items) = self.queue_snapshot(&key);
        if status.is_busy() || total > 0 {
            status.queued_turns = total;
            status.queued_human_turns = human;
            status.queued_auto_turns = auto;
            status.queued_items = items;
        }
        if status.is_busy() {
            if let Some(pid) = status.pid {
                status.pid_alive = Some(is_os_pid_or_group_alive(pid));
            }
            if status.phase == "waiting_bg" {
                status.waiting_on_background = true;
            }
        } else {
            status.pid_alive = None;
            status.waiting_on_background = false;
        }
        status.set_cache_telemetry(
            self.store
                .get_node_cache_telemetry(workspace_id, mission_id, worker_id)
                .unwrap_or_default(),
        );
        status.sandbox = self.sandbox_note_for(&key, &status);
        let summary = format!("{} ({}): {}", status.phase, status.model, status.detail);
        // why: clients apply `run_status` directly, so events must leave in the same order the states were written
        let mut states = self.run_states.lock();
        let busy = status.is_busy();
        let old = states.insert(key, status.clone());
        self.run_revision.fetch_add(1, Ordering::Release);
        let transition = old
            .as_ref()
            .is_none_or(|prev| prev.phase != status.phase || prev.started_at != status.started_at);
        let was_busy = old.is_some_and(|old| old.is_busy());
        self.emit_run_state_event(
            workspace_id,
            mission_id,
            worker_id,
            summary,
            SystemClock.now(),
            status,
            transition,
        );
        drop(states);
        if was_busy != busy {
            self.notify_pending_reports(mission_id);
        }
    }

    fn notify_pending_reports(&self, mission_id: &MissionId) {
        if let Some(wake) = self.pending_crew_reports.lock().get(mission_id) {
            wake.changed.notify_one();
        }
    }

    /// The sandbox note a status carries: the stage while a turn runs, and the failure only on the error that follows it.
    fn sandbox_note_for(&self, key: &str, status: &AgentRunStatus) -> Option<SandboxRunNote> {
        let notes = self.sandbox_notes.lock();
        let note = notes.get(key)?;
        let shown = if note.is_failed() {
            status.phase == "error"
        } else {
            status.is_busy()
        };
        shown.then(|| note.clone())
    }

    /// Records where a sandboxed turn is. The next status written for the agent carries it.
    pub(crate) fn set_sandbox_note(&self, key: &str, note: SandboxRunNote) {
        self.sandbox_notes.lock().insert(key.to_string(), note);
    }

    /// Forgets the sandbox note of an agent, as a new turn starts or its turn ended well.
    pub(crate) fn clear_sandbox_note(&self, key: &str) {
        self.sandbox_notes.lock().remove(key);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_run_state_event(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        summary: String,
        created_at: Timestamp,
        status: AgentRunStatus,
        transition: bool,
    ) {
        self.events_tx.status(
            &run_state_key(mission_id, worker_id),
            Event {
                // Like usage updates, a preview has no durable replay position.
                seq: 0,
                workspace_id: workspace_id.clone(),
                mission_id: Some(mission_id.clone()),
                worker_id: worker_id.cloned(),
                actor_type: if worker_id.is_some() {
                    "worker".to_string()
                } else {
                    "captain".to_string()
                },
                actor_id: worker_id
                    .map(|w| w.as_str().to_string())
                    .unwrap_or_else(|| mission_id.as_str().to_string()),
                kind: "agent.state".to_string(),
                summary,
                created_at,
                run_status: Some(status),
            },
            transition,
        );
    }

    fn note_run_activity(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        now: Timestamp,
        preview: Option<String>,
    ) {
        let key = run_state_key(mission_id, worker_id);
        let mut states = self.run_states.lock();
        let Some(st) = states.get_mut(&key).filter(|st| st.is_busy()) else {
            return;
        };
        self.run_revision.fetch_add(1, Ordering::Release);
        st.last_activity_at = Some(now);
        let new_preview =
            preview.filter(|p| !p.is_empty() && st.last_output_preview.as_ref() != Some(p));
        let preview_changed = new_preview.is_some();
        if preview_changed {
            st.last_output_preview = new_preview;
        }
        if preview_changed || now.unix_secs().saturating_sub(st.updated_at.unix_secs()) >= 2 {
            st.updated_at = now;
            let summary = format!("{} ({}): {}", st.phase, st.model, st.detail);
            let status = st.clone();
            self.emit_run_state_event(
                workspace_id,
                mission_id,
                worker_id,
                summary,
                now,
                status,
                false,
            );
        }
    }

    fn next_inbox_item_id(&self) -> String {
        let seq = self.inbox_seq.fetch_add(1, Ordering::Relaxed);
        format!("q-{seq}")
    }

    fn queue_snapshot(&self, key: &str) -> (u32, u32, u32, Vec<QueuedTurnSummary>) {
        let inboxes = self.agent_inboxes.lock();
        let Some(inbox) = inboxes.get(key) else {
            return (0, 0, 0, Vec::new());
        };
        let mut human_count = 0u32;
        let mut auto_count = 0u32;
        let mut human_items = Vec::new();
        let mut peer_items = Vec::new();
        let mut crew_items = Vec::new();
        for item in &inbox.items {
            let summary = QueuedTurnSummary {
                id: item.id.clone(),
                kind: item.kind,
                sender: item.sender.clone(),
                preview: truncate_preview(item.body.trim(), 96),
                queued_at: item.queued_at,
            };
            match item.kind {
                QueuedTurnKind::Human | QueuedTurnKind::AdminInterject => {
                    human_count = human_count.saturating_add(1);
                    human_items.push(summary);
                }
                QueuedTurnKind::PeerMessage => {
                    auto_count = auto_count.saturating_add(1);
                    peer_items.push(summary);
                }
                QueuedTurnKind::CrewReport => {
                    auto_count = auto_count.saturating_add(1);
                    crew_items.push(summary);
                }
            }
        }
        let total = human_count.saturating_add(auto_count);
        let mut ordered = Vec::with_capacity(inbox.items.len().min(16));
        ordered.extend(human_items);
        ordered.extend(peer_items);
        ordered.extend(crew_items);
        ordered.truncate(16);
        (total, human_count, auto_count, ordered)
    }

    fn has_queued_inbox(&self, mission_id: &MissionId, worker_id: Option<&WorkerId>) -> bool {
        let key = run_state_key(mission_id, worker_id);
        let inboxes = self.agent_inboxes.lock();
        inboxes
            .get(&key)
            .is_some_and(|inbox| !inbox.items.is_empty())
    }

    fn refresh_run_state_queue_fields(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) {
        let key = run_state_key(mission_id, worker_id);
        let (total, human, auto, items) = self.queue_snapshot(&key);
        let mut states = self.run_states.lock();
        self.run_revision.fetch_add(1, Ordering::Release);
        if let Some(st) = states.get_mut(&key) {
            st.queued_turns = total;
            st.queued_human_turns = human;
            st.queued_auto_turns = auto;
            st.queued_items = items;
            let summary = format!(
                "{} ({}): {} ({total} queued)",
                st.phase, st.model, st.detail
            );
            let status = st.clone();
            self.emit_run_state_event(
                workspace_id,
                mission_id,
                worker_id,
                summary,
                SystemClock.now(),
                status,
                false,
            );
        }
    }

    pub fn clear_worker_explicit_reported(&self, worker_id: &WorkerId) {
        self.worker_explicit_reported.lock().remove(worker_id);
    }

    fn mark_worker_explicit_reported(&self, worker_id: &WorkerId) {
        self.worker_explicit_reported
            .lock()
            .insert(worker_id.clone());
    }

    fn take_worker_explicit_reported(&self, worker_id: &WorkerId) -> bool {
        self.worker_explicit_reported.lock().remove(worker_id)
    }

    pub fn evict_queued_crew_report(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: &WorkerId,
        up_to_ts: Timestamp,
    ) -> usize {
        let key = run_state_key(mission_id, None);
        let target_wid = worker_id.as_str();
        let evicted_inbox = {
            let mut inboxes = self.agent_inboxes.lock();
            if let Some(inbox) = inboxes.get_mut(&key) {
                let before = inbox.items.len();
                inbox.items.retain(|item| {
                    !(item.kind == QueuedTurnKind::CrewReport
                        && item.dedupe_key.as_deref() == Some(target_wid)
                        && item.queued_at <= up_to_ts
                        && item.report_kind != Some(CrewReportKind::Failed))
                });
                let removed = before.saturating_sub(inbox.items.len());
                if inbox.items.is_empty() && !inbox.draining {
                    inboxes.remove(&key);
                }
                removed
            } else {
                0
            }
        };
        let evicted_pending = {
            let mut pending = self.pending_crew_reports.lock();
            if let Some(wake) = pending.get_mut(mission_id) {
                let before = wake.entries.len();
                wake.entries.retain(|entry| {
                    !(entry.worker_id == target_wid
                        && entry.queued_at <= up_to_ts
                        && entry.kind != CrewReportKind::Failed)
                });
                let removed = before.saturating_sub(wake.entries.len());
                if wake.entries.is_empty() {
                    pending.remove(mission_id);
                }
                removed
            } else {
                0
            }
        };
        if evicted_inbox > 0 {
            self.refresh_run_state_queue_fields(workspace_id, mission_id, None);
        }
        evicted_inbox.saturating_add(evicted_pending)
    }

    fn upsert_inbox_item(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        item: QueuedInboxItem,
    ) -> bool {
        let key = run_state_key(mission_id, worker_id);
        let should_spawn = {
            let mut inboxes = self.agent_inboxes.lock();
            let inbox = inboxes.entry(key).or_default();
            let same_key: Vec<(usize, Option<CrewReportKind>)> = inbox
                .items
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    e.kind == item.kind
                        && e.dedupe_key == item.dedupe_key
                        && item.dedupe_key.as_deref().is_some_and(|dk| !dk.is_empty())
                })
                .map(|(idx, e)| (idx, e.report_kind))
                .collect();
            match merge_crew_report(&same_key, item.report_kind) {
                CrewReportMerge::Drop => {}
                CrewReportMerge::Append => inbox.items.push(item),
                CrewReportMerge::Replace(idx) => {
                    let existing = &mut inbox.items[idx];
                    existing.sender = item.sender;
                    existing.body = item.body;
                    existing.queued_at = item.queued_at;
                    existing.report_kind = item.report_kind;
                }
            }
            if inbox.draining {
                false
            } else {
                inbox.draining = true;
                true
            }
        };
        self.refresh_run_state_queue_fields(workspace_id, mission_id, worker_id);
        should_spawn
    }

    fn pop_coalesced_batch(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        remaining_active_crew: usize,
    ) -> Option<CoalescedBatch> {
        let key = run_state_key(mission_id, worker_id);
        let (popped, stop_epoch): (Vec<QueuedInboxItem>, u64) = {
            let mut inboxes = self.agent_inboxes.lock();
            let inbox = inboxes.get_mut(&key)?;
            if inbox.items.is_empty() {
                inbox.draining = false;
                inboxes.remove(&key);
                return None;
            }
            let has_non_agent = inbox
                .items
                .iter()
                .any(|i| !matches!(i.reply_dest, WorkerReplyDestination::Agent { .. }));
            let items = if has_non_agent {
                let mut take = Vec::new();
                let mut keep = Vec::new();
                for item in inbox.items.drain(..) {
                    if matches!(item.reply_dest, WorkerReplyDestination::Agent { .. }) {
                        keep.push(item);
                    } else {
                        take.push(item);
                    }
                }
                inbox.items = keep;
                take
            } else {
                let first = inbox.items.remove(0);
                vec![first]
            };
            // why: read under the inbox lock, which stops also hold, so a stop counts either before or after this batch
            (items, self.stop_epoch(&key))
        };
        self.refresh_run_state_queue_fields(workspace_id, mission_id, worker_id);
        let mut batch =
            compose_coalesced_batch(&popped, worker_id.is_none(), remaining_active_crew);
        batch.stop_epoch = stop_epoch;
        Some(batch)
    }

    fn enrich_run_status(
        &self,
        key: &str,
        mut st: AgentRunStatus,
        cache: PromptCacheTelemetry,
    ) -> AgentRunStatus {
        st.set_cache_telemetry(cache);
        let (total, human, auto, items) = self.queue_snapshot(key);
        if st.is_busy() || total > 0 {
            st.queued_turns = total;
            st.queued_human_turns = human;
            st.queued_auto_turns = auto;
            st.queued_items = items;
        } else {
            st.queued_turns = 0;
            st.queued_human_turns = 0;
            st.queued_auto_turns = 0;
            st.queued_items.clear();
        }
        if st.is_busy() {
            if let Some(pid) = st.pid {
                st.pid_alive = Some(is_os_pid_or_group_alive(pid));
            }
            if st.phase == "waiting_bg" {
                st.waiting_on_background = true;
            }
        } else {
            st.pid_alive = None;
            st.waiting_on_background = false;
        }
        st
    }

    pub(crate) fn run_revision(&self) -> u64 {
        self.run_revision.load(Ordering::Acquire)
    }

    /// PID liveness is computed on reads and may change without a state
    /// write. Check only the agents included by this view, outside the lock.
    pub(crate) fn live_pids(&self, mission: Option<&MissionId>) -> Vec<u32> {
        let mut pids: Vec<_> = self
            .run_states
            .lock()
            .iter()
            .filter(|(key, state)| {
                state.is_busy()
                    && match mission {
                        Some(mid) => key
                            .split_once(':')
                            .is_some_and(|(id, _)| id == mid.as_str()),
                        None => key.ends_with(":captain"),
                    }
            })
            .filter_map(|(_, state)| state.pid)
            .collect();
        pids.retain(|pid| is_os_pid_or_group_alive(*pid));
        pids.sort_unstable();
        pids
    }

    pub fn clear_run_state(&self, mission_id: &MissionId, worker_id: Option<&WorkerId>) {
        let key = run_state_key(mission_id, worker_id);
        {
            let mut states = self.run_states.lock();
            states.remove(&key);
            self.events_tx.clear_status(&key);
            self.run_revision.fetch_add(1, Ordering::Release);
        }
        self.sandbox_notes.lock().remove(&key);
        self.notify_pending_reports(mission_id);
    }

    /// Use the live values before the full view fills in default idle labels.
    /// An agent can have an inbox even before its first turn starts.
    pub(crate) fn get_lite_mission_run_states(
        &self,
        mission: &Mission,
        workers: &[Worker],
    ) -> (AgentRunStatus, BTreeMap<String, AgentRunStatus>) {
        let (captain, _) = self.get_mission_run_states(mission, &[]);
        let queued: HashSet<_> = self
            .agent_inboxes
            .lock()
            .iter()
            .filter(|(_, inbox)| !inbox.items.is_empty())
            .map(|(key, _)| key.clone())
            .collect();
        let states = self.run_states.lock();
        let mut live = Vec::new();
        for worker in workers {
            let key = run_state_key(&mission.id, Some(&worker.id));
            let current = states
                .get(&key)
                .filter(|st| st.provider == worker.provider && st.model == worker.model);
            if !current.is_some_and(has_run_detail) && !queued.contains(&key) {
                continue;
            }
            let status = current.cloned().unwrap_or_else(|| {
                AgentRunStatus::idle(
                    worker.provider,
                    &worker.model,
                    worker.session_id.is_some(),
                    worker.updated_at,
                )
            });
            live.push((worker, key, status));
        }
        drop(states);
        let workers = live
            .into_iter()
            .map(|(worker, key, mut status)| {
                if status.is_busy() || queued.contains(&key) {
                    status = self.enrich_run_status(&key, status, worker.cache_telemetry());
                } else {
                    status.set_cache_telemetry(worker.cache_telemetry());
                }
                (worker.id.as_str().to_owned(), status)
            })
            .collect();
        (captain, workers)
    }

    #[must_use]
    pub fn get_mission_run_states(
        &self,
        mission: &Mission,
        workers: &[Worker],
    ) -> (AgentRunStatus, BTreeMap<String, AgentRunStatus>) {
        let states = self.run_states.lock();
        let cap_key = run_state_key(&mission.id, None);
        let captain_state = states
            .get(&cap_key)
            .filter(|st| {
                st.provider == mission.captain_provider && st.model == mission.captain_model
            })
            .cloned()
            .map(|mut st| {
                if st.phase == "idle" {
                    st.session_active = mission.captain_session_id.is_some();
                    st.detail = if st.session_active {
                        "Active session".to_string()
                    } else {
                        "Ready".to_string()
                    };
                }
                st
            })
            .unwrap_or_else(|| {
                AgentRunStatus::idle(
                    mission.captain_provider,
                    &mission.captain_model,
                    mission.captain_session_id.is_some(),
                    mission.updated_at,
                )
            });

        let mut raw_worker_states = Vec::with_capacity(workers.len());
        for w in workers {
            let w_key = run_state_key(&mission.id, Some(&w.id));
            let st = states
                .get(&w_key)
                .filter(|st| st.provider == w.provider && st.model == w.model)
                .cloned()
                .map(|mut st| {
                    if st.phase == "idle" {
                        st.session_active = w.session_id.is_some();
                        st.detail = if st.session_active {
                            "Active session".to_string()
                        } else {
                            "Ready".to_string()
                        };
                    }
                    st
                })
                .unwrap_or_else(|| {
                    AgentRunStatus::idle(w.provider, &w.model, w.session_id.is_some(), w.updated_at)
                });
            raw_worker_states.push((w.id.as_str().to_string(), w_key, st, w.cache_telemetry()));
        }
        drop(states);

        let captain_state =
            self.enrich_run_status(&cap_key, captain_state, mission.cache_telemetry());
        let mut worker_states = BTreeMap::new();
        for (wid_s, w_key, st, cache) in raw_worker_states {
            worker_states.insert(wid_s, self.enrich_run_status(&w_key, st, cache));
        }

        (captain_state, worker_states)
    }

    #[must_use]
    pub fn get_all_captain_run_states(
        &self,
        missions: &[Mission],
    ) -> BTreeMap<String, AgentRunStatus> {
        let states = self.run_states.lock();
        let mut raw = Vec::with_capacity(missions.len());
        for mission in missions {
            let cap_key = run_state_key(&mission.id, None);
            let st = states
                .get(&cap_key)
                .filter(|st| {
                    st.provider == mission.captain_provider && st.model == mission.captain_model
                })
                .cloned()
                .map(|mut st| {
                    if st.phase == "idle" {
                        st.session_active = mission.captain_session_id.is_some();
                        st.detail = if st.session_active {
                            "Active session".to_string()
                        } else {
                            "Ready".to_string()
                        };
                    }
                    st
                })
                .unwrap_or_else(|| {
                    AgentRunStatus::idle(
                        mission.captain_provider,
                        &mission.captain_model,
                        mission.captain_session_id.is_some(),
                        mission.updated_at,
                    )
                });
            raw.push((
                mission.id.as_str().to_string(),
                cap_key,
                st,
                mission.cache_telemetry(),
            ));
        }
        drop(states);
        let mut out = BTreeMap::new();
        for (mid_s, cap_key, st, cache) in raw {
            out.insert(mid_s, self.enrich_run_status(&cap_key, st, cache));
        }
        out
    }

    #[must_use]
    pub fn get_all_worker_run_states(
        &self,
        workers: &[Worker],
    ) -> BTreeMap<String, AgentRunStatus> {
        self.worker_run_states(workers, false)
    }

    /// Like `get_all_worker_run_states`, without the entries that say nothing: a finished crewmate that is
    /// idle with nothing queued. A fleet of mostly finished crewmates is then a few entries, not one each,
    /// and every client already reads a missing entry as idle.
    #[must_use]
    pub fn get_live_worker_run_states(
        &self,
        workers: &[Worker],
    ) -> BTreeMap<String, AgentRunStatus> {
        self.worker_run_states(workers, true)
    }

    fn worker_run_states(
        &self,
        workers: &[Worker],
        skip_idle_finished: bool,
    ) -> BTreeMap<String, AgentRunStatus> {
        let states = self.run_states.lock();
        let mut raw = Vec::with_capacity(workers.len());
        for w in workers {
            let key = run_state_key(&w.mission_id, Some(&w.id));
            let st = states
                .get(&key)
                .filter(|st| st.provider == w.provider && st.model == w.model)
                .cloned()
                .map(|mut st| {
                    if st.phase == "idle" {
                        st.session_active = w.session_id.is_some();
                        st.detail = if st.session_active {
                            "Active session".to_string()
                        } else {
                            "Ready".to_string()
                        };
                    }
                    st
                })
                .unwrap_or_else(|| {
                    AgentRunStatus::idle(w.provider, &w.model, w.session_id.is_some(), w.updated_at)
                });
            raw.push((
                w.id.as_str().to_string(),
                key,
                st,
                w.cache_telemetry(),
                skip_idle_finished && w.state.is_terminal(),
            ));
        }
        drop(states);
        let mut out = BTreeMap::new();
        for (wid_s, key, st, cache, finished) in raw {
            let status = self.enrich_run_status(&key, st, cache);
            if finished && status.phase == "idle" && status.queued_turns == 0 {
                continue;
            }
            out.insert(wid_s, status);
        }
        out
    }

    #[must_use]
    pub const fn mode(&self) -> RuntimeMode {
        self.mode
    }

    #[must_use]
    pub fn daemon_url(&self) -> &str {
        &self.daemon_url
    }

    #[must_use]
    pub fn resolve_skills_prompt_for_node(
        &self,
        mission: &Mission,
        worker: Option<&Worker>,
    ) -> (String, String) {
        let skills = self
            .store
            .resolve_skills_for_node(
                &mission.workspace_id,
                mission.project_id.as_ref(),
                Some(&mission.id),
                worker.map(|w| &w.id),
            )
            .unwrap_or_default();
        let section = render_skills_prompt_section(&skills);
        let fp = skills_fingerprint(&skills);
        (section, fp)
    }

    fn build_prompt_with_defaults(
        &self,
        mission: &Mission,
        worker: Option<&Worker>,
        parent_name: Option<&str>,
        project_name: Option<&str>,
        skills_section: &str,
    ) -> String {
        let crew_defaults = self
            .store
            .get_mission_worker_defaults(&mission.workspace_id, &mission.id)
            .ok();
        let role_routing = if mission.hillclimb_enabled {
            self.store
                .get_mission_role_routing_internal(&mission.workspace_id, &mission.id)
                .ok()
        } else {
            None
        };
        build_captain_system_prompt(
            mission,
            worker,
            parent_name,
            project_name,
            skills_section,
            crew_defaults.as_ref(),
            role_routing.as_ref(),
        )
    }

    #[must_use]
    pub fn render_node_system_prompt(
        &self,
        mission: &Mission,
        worker: Option<&Worker>,
        parent_name: Option<&str>,
        project_name: Option<&str>,
    ) -> String {
        let (section, fp) = self.resolve_skills_prompt_for_node(mission, worker);
        let key = run_state_key(&mission.id, worker.map(|w| &w.id));
        self.last_skills_fingerprints.lock().insert(key, fp);
        let mut prompt =
            self.build_prompt_with_defaults(mission, worker, parent_name, project_name, &section);
        self.append_context_pins_to_prompt(mission, worker, &mut prompt);
        prompt
    }

    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn resolve_resume_system_prompt(
        &self,
        provider: ProviderPlan,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        had_session: bool,
        needs_briefing: bool,
        full_sys_prompt: &str,
        skills_section: &str,
        skills_fp: &str,
    ) -> Option<String> {
        let key = run_state_key(mission_id, worker_id);
        let prev_fp = {
            let mut guard = self.last_skills_fingerprints.lock();
            let prev = guard.get(&key).cloned();
            guard.insert(key, skills_fp.to_string());
            prev
        };
        if !had_session || needs_briefing {
            return Some(full_sys_prompt.to_string());
        }
        let changed = prev_fp.as_deref() != Some(skills_fp);
        if !skills_section.is_empty() {
            if provider == ProviderPlan::Claude || changed {
                return Some(skills_section.to_string());
            }
            return None;
        }
        if prev_fp.as_deref().is_some_and(|p| !p.is_empty()) {
            return Some(
                "<helmroom_skills>\nAll previously attached skills have been detached from your context.\n</helmroom_skills>"
                    .to_string(),
            );
        }
        None
    }

    #[must_use]
    pub fn subscribe_events(&self) -> broadcast::Receiver<Event> {
        self.events_tx.subscribe()
    }

    #[must_use]
    pub fn usage_refresher(&self) -> &Arc<LiveUsageRefresher> {
        &self.usage_refresher
    }

    fn refresh_usage_after_turn(&self, workspace_id: &WorkspaceId, provider: ProviderPlan) {
        if self.mode == RuntimeMode::Live {
            self.usage_refresher
                .schedule_post_turn(workspace_id, provider);
        }
    }

    fn append_context_pins_to_prompt(
        &self,
        mission: &Mission,
        worker: Option<&Worker>,
        prompt: &mut String,
    ) {
        if let Ok(pins) = self.store.list_context_pins_for_node(
            &mission.workspace_id,
            mission.project_id.as_ref(),
            &mission.id,
            worker.map(|w| &w.id),
        ) && let Some(section) = helmroom_core::pins::format_context_pins_section(
            &pins,
            helmroom_core::pins::AGENT_CONTEXT_PINS_MAX_BYTES,
        ) {
            prompt.push_str("\n\n");
            prompt.push_str(&section);
        }
    }

    #[must_use]
    pub fn build_node_system_prompt(
        &self,
        mission: &Mission,
        worker: Option<&Worker>,
        parent_name: Option<&str>,
        project_name: Option<&str>,
    ) -> String {
        self.render_node_system_prompt(mission, worker, parent_name, project_name)
    }

    pub(crate) fn focus_snapshot(
        &self,
        principal: &Principal,
        mission: &MissionId,
    ) -> crate::events::FocusSnapshot {
        self.events_tx.focus_snapshot(principal, mission)
    }

    pub(crate) fn subscribe_frames(&self) -> broadcast::Receiver<Arc<Frame>> {
        self.events_tx.frames()
    }

    pub fn publish_latest_events(&self, principal: &Principal, since_seq: i64) {
        // The read, ordered sends and cursor advance form one operation. Different
        // workspaces share SQLite sequence numbers but never share a cursor.
        const PAGE: usize = 128;
        let mut published = self.published.lock();
        let cursor = published
            .entry(principal.workspace_id.clone())
            .or_insert(since_seq.max(0));
        while let Ok(events) = self.store.list_events_since(principal, *cursor, PAGE) {
            let more = events.len() == PAGE;
            for event in events {
                if let Some(mid) = &event.mission_id
                    && event.kind.starts_with("worker.")
                {
                    self.notify_pending_reports(mid);
                }
                *cursor = event.seq;
                self.events_tx.send(event, Some(&self.store));
            }
            if !more {
                break;
            }
        }
    }

    fn resolve_cli_binary_for_workspace_plan(
        &self,
        workspace_id: &WorkspaceId,
        plan: ProviderPlan,
    ) -> Option<PathBuf> {
        if let Ok(accounts) = self.store.list_provider_accounts(workspace_id, Some(plan)) {
            for acc in accounts.into_iter().filter(|a| a.enabled) {
                if !acc.cli_command.trim().is_empty()
                    && let Some(path) = resolve_cli_command(&acc.cli_command)
                    && (plan != ProviderPlan::Grok || !is_legacy_regex_grok_binary(&path))
                {
                    return Some(path);
                }
            }
        }
        resolve_cli_binary_for_plan(plan)
    }

    /// Reports which provider CLIs are installed, reusing the last answer for up to 30 seconds.
    #[must_use]
    pub fn probe_providers(&self) -> Vec<ProviderStatus> {
        // why: holding the lock while probing makes concurrent callers share one probe and stops an invalidation from being overwritten by an older result
        let mut cache = self.provider_probe_cache.lock();
        if let Some((probed_at, statuses)) = cache.as_ref()
            && probed_at.elapsed() < PROVIDER_PROBE_TTL
        {
            return statuses.clone();
        }
        let statuses = self.probe_providers_uncached();
        *cache = Some((Instant::now(), statuses.clone()));
        statuses
    }

    pub fn invalidate_provider_probe_cache(&self) {
        *self.provider_probe_cache.lock() = None;
        self.cli_found_at.lock().clear();
    }

    fn probe_providers_uncached(&self) -> Vec<ProviderStatus> {
        let default_ws = WorkspaceId::default_workspace();
        ProviderPlan::ALL
            .iter()
            .map(|&plan| {
                let bin = plan.binary_name();
                if self.mode == RuntimeMode::SimulatedDemo {
                    return ProviderStatus {
                        plan,
                        display_name: plan.display_name().to_string(),
                        binary: bin.to_string(),
                        harness: plan.harness_label().to_string(),
                        available: true,
                        resolved_path: Some(format!("simulated://{bin}")),
                        detail: "Simulated demo mode active".to_string(),
                    };
                }
                match self.resolve_cli_binary_for_workspace_plan(&default_ws, plan) {
                    Some(path) => {
                        let resolved_name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(bin)
                            .to_string();
                        ProviderStatus {
                            plan,
                            display_name: plan.display_name().to_string(),
                            binary: resolved_name.clone(),
                            harness: plan.harness_label().to_string(),
                            available: true,
                            resolved_path: Some(path.display().to_string()),
                            detail: format!("Ready ({resolved_name})"),
                        }
                    }
                    None => ProviderStatus {
                        plan,
                        display_name: plan.display_name().to_string(),
                        binary: bin.to_string(),
                        harness: plan.harness_label().to_string(),
                        available: false,
                        resolved_path: None,
                        detail: format!(
                            "Install with `{}` (or set {} or configure a per-account CLI command) to run {}",
                            plan.install_hint(),
                            plan_binary_override_env(plan),
                            plan.display_name()
                        ),
                    },
                }
            })
            .collect()
    }

    pub fn ensure_provider_available(&self, plan: ProviderPlan) -> Result<(), CaptainError> {
        self.ensure_provider_available_in_workspace(&WorkspaceId::default_workspace(), plan)
    }

    fn ensure_provider_available_in_workspace(
        &self,
        workspace_id: &WorkspaceId,
        plan: ProviderPlan,
    ) -> Result<(), CaptainError> {
        if self.mode == RuntimeMode::SimulatedDemo {
            return Ok(());
        }
        // why: finding the CLI walks every PATH folder and, for some providers, runs it for its version; a message would pay for that twice before it is answered. Only a found CLI is remembered, so installing one takes effect at once, and one removed in the meantime fails when the turn starts
        let key = (workspace_id.clone(), plan);
        if self
            .cli_found_at
            .lock()
            .get(&key)
            .is_some_and(|found_at| found_at.elapsed() < PROVIDER_PROBE_TTL)
        {
            return Ok(());
        }
        if self
            .resolve_cli_binary_for_workspace_plan(workspace_id, plan)
            .is_some()
        {
            self.cli_found_at.lock().insert(key, Instant::now());
            return Ok(());
        }
        Err(CaptainError::new(
            ErrorCode::ProviderUnavailable,
            format!(
                "Provider '{}' requires `{}` on PATH (or `{}`, or a per-account CLI command), which was not found.",
                plan.display_name(),
                plan.binary_name(),
                plan_binary_override_env(plan),
            ),
            format!(
                "Install it with `{}`, set {}, or set a custom CLI command on your connected account in Settings -> Plans & Usage.",
                plan.install_hint(),
                plan_binary_override_env(plan),
            ),
        ))
    }

    pub fn preflight_live_chat(
        &self,
        workspace_id: &WorkspaceId,
        plan: ProviderPlan,
    ) -> Result<(), CaptainError> {
        if self.mode == RuntimeMode::SimulatedDemo {
            return Ok(());
        }
        if !self.store.has_connected_account(workspace_id, plan)? {
            return Err(CaptainError::new(
                ErrorCode::ProviderUnavailable,
                format!("No {} plan is connected yet.", plan.display_name()),
                format!(
                    "Open Settings -> Plans & Usage to connect a {} account before messaging this agent.",
                    plan.display_name()
                ),
            ));
        }
        self.ensure_provider_available_in_workspace(workspace_id, plan)
    }

    pub fn seed_demo_workspace(&self) -> Result<Mission, CaptainError> {
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "demo");
        let existing = self.store.list_missions(&op)?;
        if let Some(first) = existing.into_iter().next() {
            return Ok(first);
        }

        let proj_launch = self.store.create_project(
            &op,
            &CreateProjectRequest {
                name: "canon-surf".to_string(),
                description: "Launch API, session architecture, and release polish".to_string(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;
        let proj_docs = self.store.create_project(
            &op,
            &CreateProjectRequest {
                name: "docs-hub".to_string(),
                description: "Customer guides, onboarding copy, and quickstarts".to_string(),
                workspace_dir: String::new(),

                parent_project_id: None,
                sandbox_profile_id: None,
            },
        )?;

        self.store.ensure_default_accounts(&ws)?;
        let claude_2 = self.store.create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Claude,
                label: "#2 (Work)".to_string(),
                auth_method: "setup_token".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                secret_value: "sk-ant-oat01-demo-work-seat".to_string(),
                is_default: false,
            },
        )?;
        let claude_3 = self.store.create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Claude,
                label: "#3 (Overflow)".to_string(),
                auth_method: "setup_token".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: String::new(),
                env_var_name: "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                secret_value: "sk-ant-oat01-demo-overflow-seat".to_string(),
                is_default: false,
            },
        )?;
        let codex_2 = self.store.create_provider_account(
            &op,
            &CreateAccountRequest {
                provider: ProviderPlan::Codex,
                label: "#2 (Team)".to_string(),
                auth_method: "device_oauth".to_string(),
                workspace_ref: String::new(),
                cli_command: String::new(),
                config_dir: "~/.helmroom/profiles/codex/team".to_string(),
                env_var_name: "CODEX_HOME".to_string(),
                secret_value: String::new(),
                is_default: false,
            },
        )?;

        let all_accounts = self.store.list_provider_accounts(&ws, None)?;
        for acc in all_accounts {
            if acc.is_default {
                match acc.provider {
                    ProviderPlan::Gemini => {
                        let _ = self
                            .store
                            .update_account_auth_meta(&ws, &acc.id, "agy_cli", "");
                    }
                    ProviderPlan::Grok => {
                        let _ =
                            self.store
                                .update_account_auth_meta(&ws, &acc.id, "browser_oauth", "");
                    }
                    ProviderPlan::OpenCode => {
                        let _ = self
                            .store
                            .update_account_auth_meta(&ws, &acc.id, "api_key", "");
                    }
                    ProviderPlan::OpenCodeGo => {
                        let _ = self.store.update_account_auth_meta(
                            &ws,
                            &acc.id,
                            "workspace_key",
                            "wrk_01J8MN2Q",
                        );
                    }
                    ProviderPlan::OpenRouter => {
                        let _ = self
                            .store
                            .update_account_auth_meta(&ws, &acc.id, "api_key", "");
                    }
                    ProviderPlan::Claude | ProviderPlan::Codex => {}
                }
            }
            let upd = if acc.provider == ProviderPlan::Claude && acc.id == claude_2.id {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(74),
                    five_hour_resets_at: "in 2h 15m".to_string(),
                    weekly_left_pct: Some(83),
                    weekly_resets_at: "Sun 10:00 AM".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 112_000,
                    local_tokens_7d: 486_000,
                    cache_hit_pct: 84,
                    estimated_cost_micros: 1_820_000,
                    status_note: "Simulated demo seat".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "claude-5h".to_string(),
                            label: "5-hour session".to_string(),
                            left_pct: Some(74),
                            resets_at: "in 2h 15m".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "claude-weekly".to_string(),
                            label: "7-day weekly".to_string(),
                            left_pct: Some(83),
                            resets_at: "Sun 10:00 AM".to_string(),
                            detail: String::new(),
                        },
                    ],
                }
            } else if acc.provider == ProviderPlan::Claude && acc.id == claude_3.id {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(100),
                    five_hour_resets_at: String::new(),
                    weekly_left_pct: Some(100),
                    weekly_resets_at: "Mon 8:00 AM".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 0,
                    local_tokens_7d: 14_000,
                    cache_hit_pct: 78,
                    estimated_cost_micros: 60_000,
                    status_note: "Simulated demo seat".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "claude-5h".to_string(),
                            label: "5-hour session".to_string(),
                            left_pct: Some(100),
                            resets_at: String::new(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "claude-weekly".to_string(),
                            label: "7-day weekly".to_string(),
                            left_pct: Some(100),
                            resets_at: "Mon 8:00 AM".to_string(),
                            detail: String::new(),
                        },
                    ],
                }
            } else if acc.provider == ProviderPlan::Claude {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(96),
                    five_hour_resets_at: "in 4h 05m".to_string(),
                    weekly_left_pct: Some(100),
                    weekly_resets_at: "Sun 10:00 AM".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 185_900,
                    local_tokens_7d: 312_000,
                    cache_hit_pct: 77,
                    estimated_cost_micros: 910_000,
                    status_note: "Simulated demo seat".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "claude-5h".to_string(),
                            label: "5-hour session".to_string(),
                            left_pct: Some(96),
                            resets_at: "in 4h 05m".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "claude-weekly".to_string(),
                            label: "7-day weekly".to_string(),
                            left_pct: Some(100),
                            resets_at: "Sun 10:00 AM".to_string(),
                            detail: String::new(),
                        },
                    ],
                }
            } else if acc.provider == ProviderPlan::Codex && acc.id == codex_2.id {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(92),
                    five_hour_resets_at: "in 3h 40m".to_string(),
                    weekly_left_pct: Some(95),
                    weekly_resets_at: "Tue 6:00 PM".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 44_000,
                    local_tokens_7d: 148_000,
                    cache_hit_pct: 81,
                    estimated_cost_micros: 420_000,
                    status_note: "Simulated demo seat".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "codex-5h".to_string(),
                            label: "5-hour window".to_string(),
                            left_pct: Some(92),
                            resets_at: "in 3h 40m".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "codex-weekly".to_string(),
                            label: "Weekly window".to_string(),
                            left_pct: Some(95),
                            resets_at: "Tue 6:00 PM".to_string(),
                            detail: String::new(),
                        },
                    ],
                }
            } else if acc.provider == ProviderPlan::Codex {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(86),
                    five_hour_resets_at: "in 1h 50m".to_string(),
                    weekly_left_pct: Some(88),
                    weekly_resets_at: "Mon 9:00 AM".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 101_600,
                    local_tokens_7d: 280_000,
                    cache_hit_pct: 80,
                    estimated_cost_micros: 690_000,
                    status_note: "Simulated demo seat".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "codex-5h".to_string(),
                            label: "5-hour window".to_string(),
                            left_pct: Some(86),
                            resets_at: "in 1h 50m".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "codex-weekly".to_string(),
                            label: "Weekly window".to_string(),
                            left_pct: Some(88),
                            resets_at: "Mon 9:00 AM".to_string(),
                            detail: String::new(),
                        },
                    ],
                }
            } else if acc.provider == ProviderPlan::Gemini {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(98),
                    five_hour_resets_at: "in 4h 27m".to_string(),
                    weekly_left_pct: Some(90),
                    weekly_resets_at: "in 5d 8h".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 74_300,
                    local_tokens_7d: 190_000,
                    cache_hit_pct: 75,
                    estimated_cost_micros: 140_000,
                    status_note: "Live Antigravity (agy) quota pools".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "gemini-5h".to_string(),
                            label: "Gemini · 5-hour".to_string(),
                            left_pct: Some(98),
                            resets_at: "in 4h 27m".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "gemini-weekly".to_string(),
                            label: "Gemini · Weekly".to_string(),
                            left_pct: Some(90),
                            resets_at: "in 5d 8h".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "3p-5h".to_string(),
                            label: "Claude & GPT · 5-hour".to_string(),
                            left_pct: Some(100),
                            resets_at: String::new(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "3p-weekly".to_string(),
                            label: "Claude & GPT · Weekly".to_string(),
                            left_pct: Some(100),
                            resets_at: String::new(),
                            detail: String::new(),
                        },
                    ],
                }
            } else if acc.provider == ProviderPlan::Grok {
                AccountProbeUpdate {
                    five_hour_left_pct: None,
                    five_hour_resets_at: String::new(),
                    weekly_left_pct: Some(96),
                    weekly_resets_at: "in 4d 12h".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 42_000,
                    local_tokens_7d: 128_000,
                    cache_hit_pct: 79,
                    estimated_cost_micros: 260_000,
                    status_note: "Live Grok Build quota (Premium)".to_string(),
                    usage_buckets: vec![UsageBucket {
                        id: "grok-weekly".to_string(),
                        label: "7-day weekly".to_string(),
                        left_pct: Some(96),
                        resets_at: "in 4d 12h".to_string(),
                        detail: "Premium".to_string(),
                    }],
                }
            } else if acc.provider == ProviderPlan::OpenRouter {
                AccountProbeUpdate {
                    five_hour_left_pct: None,
                    five_hour_resets_at: String::new(),
                    weekly_left_pct: Some(89),
                    weekly_resets_at: "Pay-as-you-go".to_string(),
                    credit_balance_micros: Some(24_500_000),
                    local_tokens_5h: 102_400,
                    local_tokens_7d: 215_000,
                    cache_hit_pct: 68,
                    estimated_cost_micros: 380_000,
                    status_note: "Simulated demo credits ($24.50 left)".to_string(),
                    usage_buckets: vec![UsageBucket {
                        id: "openrouter-credits".to_string(),
                        label: "Prepaid credits".to_string(),
                        left_pct: Some(89),
                        resets_at: String::new(),
                        detail: "$24.50 left · Pay-as-you-go".to_string(),
                    }],
                }
            } else if acc.provider == ProviderPlan::OpenCodeGo {
                AccountProbeUpdate {
                    five_hour_left_pct: Some(92),
                    five_hour_resets_at: "in 4h 12m".to_string(),
                    weekly_left_pct: Some(95),
                    weekly_resets_at: "Mon 12:00 AM".to_string(),
                    credit_balance_micros: None,
                    local_tokens_5h: 55_500,
                    local_tokens_7d: 120_000,
                    cache_hit_pct: 72,
                    estimated_cost_micros: 210_000,
                    status_note: "Workspace wrk_01J8MN2Q Go allowance".to_string(),
                    usage_buckets: vec![
                        UsageBucket {
                            id: "go-5h".to_string(),
                            label: "5-hour rolling".to_string(),
                            left_pct: Some(92),
                            resets_at: "in 4h 12m".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "go-weekly".to_string(),
                            label: "Weekly".to_string(),
                            left_pct: Some(95),
                            resets_at: "Mon 12:00 AM".to_string(),
                            detail: String::new(),
                        },
                        UsageBucket {
                            id: "go-monthly".to_string(),
                            label: "Monthly".to_string(),
                            left_pct: Some(97),
                            resets_at: "in 18d 4h".to_string(),
                            detail: String::new(),
                        },
                    ],
                }
            } else {
                AccountProbeUpdate {
                    five_hour_left_pct: None,
                    five_hour_resets_at: String::new(),
                    weekly_left_pct: None,
                    weekly_resets_at: String::new(),
                    credit_balance_micros: Some(18_400_000),
                    local_tokens_5h: 55_500,
                    local_tokens_7d: 120_000,
                    cache_hit_pct: 72,
                    estimated_cost_micros: 210_000,
                    status_note: "OpenCode Console pay-as-you-go credits".to_string(),
                    usage_buckets: vec![UsageBucket {
                        id: "opencode-credits".to_string(),
                        label: "Console credits".to_string(),
                        left_pct: None,
                        resets_at: String::new(),
                        detail: "$18.40 left · Pay-as-you-go".to_string(),
                    }],
                }
            };
            let _ = self.store.update_account_probe_snapshot(&ws, &acc.id, &upd);
        }

        let m1 = self.store.create_mission_full(
            &op,
            Some(&proj_launch.id),
            None,
            Some("Nova"),
            Some("nova"),
            "Product Launch Crew",
            "Coordinate API design, security review, and release notes across nested specialist crewmates.",
            "",
            "",
            ProviderPlan::Claude,
            Some("claude-sonnet-4-6"),
            Some(ReasoningEffort::Medium),
        )?;
        self.store
            .set_captain_session(&ws, &m1.id, "claude-nova-01")?;
        let _ = self.store.record_node_usage(
            &ws,
            &m1.id,
            None,
            24_200,
            16_400,
            12_800,
            118_000,
            14_500,
            Some(38_400),
        );

        let m2 = self.store.create_mission_full(
            &op,
            Some(&proj_docs.id),
            None,
            Some("Atlas"),
            Some("atlas"),
            "Docs & Support Crew",
            "Track customer questions, onboarding guides, and quickstart polish.",
            "",
            "",
            ProviderPlan::Codex,
            Some("gpt-5.3-codex"),
            Some(ReasoningEffort::Medium),
        )?;
        self.store
            .set_captain_session(&ws, &m2.id, "codex-atlas-02")?;
        let _ = self.store.record_node_usage(
            &ws,
            &m2.id,
            None,
            6_200,
            3_400,
            1_800,
            24_000,
            2_100,
            Some(14_200),
        );

        let _ = self.store.write_shared_file(
            &op,
            &m1.id,
            "brief.md",
            "# Product Launch Brief\n\n- Goal: Ship v1 API and onboarding docs together.\n- Shared space: Drop drafts, contracts, and checklists here so any crewmate in the crew can read them.\n",
        );
        let _ = self.store.write_shared_file(
            &op,
            &m1.id,
            "api-contract.md",
            "# API Contract Draft\n\n- POST /v1/chat (scoped to direct parent, sibling, or child)\n- GET /v1/missions/:id/workspace\n- PUT /v1/missions/:id/workspace/file\n",
        );
        let _ = self.store.write_shared_file(
            &op,
            &m1.id,
            "launch-checklist.md",
            "# Launch Checklist\n\n[x] Core API endpoints agreed\n[x] Edge cases reviewed by Echo\n[ ] Final onboarding copy sign-off\n",
        );
        let _ = self.store.write_shared_file(
            &op,
            &m1.id,
            "demos/launch-card.html",
            "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\" />\n<title>Launch Readiness Card</title>\n<style>\n  body { margin: 0; font-family: system-ui, sans-serif; background: #111318; color: #eef0f4; padding: 20px; }\n  .card { max-width: 460px; border: 1px solid #2b303c; border-radius: 14px; padding: 18px 20px; background: #181b22; }\n  .pill { display: inline-block; padding: 3px 10px; border-radius: 99px; font-size: 11px; font-weight: 700; background: rgba(52,211,153,.16); color: #34d399; }\n  h1 { font-size: 18px; margin: 10px 0 6px; }\n  p { margin: 0 0 12px; color: #9ea6b8; font-size: 13px; line-height: 1.5; }\n  ul { margin: 0; padding-left: 18px; font-size: 13px; color: #d5dae5; }\n</style>\n</head>\n<body>\n  <div class=\"card\">\n    <span class=\"pill\">READY FOR REVIEW</span>\n    <h1>Canon Surf v1 Launch</h1>\n    <p>Shared HTML preview authored in Helmroom's mission workspace.</p>\n    <ul>\n      <li>API contract verified by Scout &amp; Cipher</li>\n      <li>Edge-case clock skew checks passed by Echo</li>\n      <li>Onboarding copy drafted by Quill</li>\n    </ul>\n  </div>\n</body>\n</html>\n",
        );
        let demo_ts = self.store.now().unix_secs();
        let _ = self
            .store
            .record_disk_file_author(&ws, &m1.id, "brief.md", "Nova", 177, demo_ts);
        let _ = self.store.record_disk_file_author(
            &ws,
            &m1.id,
            "api-contract.md",
            "Scout",
            154,
            demo_ts,
        );
        let _ = self.store.record_disk_file_author(
            &ws,
            &m1.id,
            "launch-checklist.md",
            "Echo",
            117,
            demo_ts,
        );
        let _ = self.store.record_disk_file_author(
            &ws,
            &m1.id,
            "demos/launch-card.html",
            "Quill",
            740,
            demo_ts,
        );
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "api-contract.md", "Nova");
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "api-contract.md", "Cipher");
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "api-contract.md", "Quill");
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "brief.md", "Scout");
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "brief.md", "Quill");
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "demos/launch-card.html", "Nova");
        let _ = self
            .store
            .record_shared_file_read(&ws, &m1.id, "demos/launch-card.html", "Scout");
        let _ = self.store.write_shared_file(
            &op,
            &m2.id,
            "faq-draft.md",
            "# FAQ Draft\n\nQ: Do I need a separate API proxy?\nA: No. Captain runs directly on your existing Claude, Codex, Gemini, OpenCode, OpenCode Go, or OpenRouter plan.\n",
        );
        let _ =
            self.store
                .record_disk_file_author(&ws, &m2.id, "faq-draft.md", "Atlas", 160, demo_ts);
        let _ = self
            .store
            .record_shared_file_read(&ws, &m2.id, "faq-draft.md", "Wren");

        let scout = self.store.spawn_worker_with_profile(
            &op,
            &m1.id,
            None,
            Some("Scout"),
            Some("scout"),
            "Research API & session flow",
            "Break down the API surface and delegate deep token-rotation edge cases to sub-crewmates.",
            Some(ProviderPlan::Codex),
            Some("gpt-5.4"),
            Some(ReasoningEffort::High),
            None,
        )?;
        let _ = self.store.record_node_usage(
            &ws,
            &m1.id,
            Some(&scout.id),
            14_800,
            9_200,
            7_400,
            62_000,
            8_200,
            Some(26_500),
        );
        self.store.transition_worker(
            &op,
            &scout.id,
            WorkerTransition::Start,
            Some("Coordinating API contract with nested sub-crewmates"),
        )?;

        let quill = self.store.spawn_worker_with_profile(
            &op,
            &m1.id,
            None,
            Some("Quill"),
            Some("quill"),
            "Draft launch & onboarding copy",
            "Write concise onboarding notes in the shared workspace based on api-contract.md.",
            Some(ProviderPlan::OpenCode),
            Some("anthropic/claude-sonnet-4-6"),
            Some(ReasoningEffort::Low),
            None,
        )?;
        let _ = self.store.record_node_usage(
            &ws,
            &m1.id,
            Some(&quill.id),
            9_100,
            6_400,
            2_200,
            34_000,
            3_800,
            Some(18_100),
        );
        self.store.transition_worker(
            &op,
            &quill.id,
            WorkerTransition::Start,
            Some("Drafting onboarding copy"),
        )?;
        self.store.transition_worker(
            &op,
            &quill.id,
            WorkerTransition::FinishWork,
            Some("Drafted launch notes in shared workspace"),
        )?;

        let cipher = self.store.spawn_worker_with_profile(
            &op,
            &m1.id,
            Some(&scout.id),
            Some("Cipher"),
            Some("cipher"),
            "Session & key rotation spec",
            "Design short-lived session rotation and verify edge cases.",
            Some(ProviderPlan::OpenRouter),
            Some("deepseek/deepseek-r1"),
            Some(ReasoningEffort::High),
            None,
        )?;
        let _ = self.store.record_node_usage(
            &ws,
            &m1.id,
            Some(&cipher.id),
            18_200,
            11_400,
            14_600,
            52_000,
            6_100,
            Some(31_400),
        );
        self.store.transition_worker(
            &op,
            &cipher.id,
            WorkerTransition::Start,
            Some("Drafting rotation rules and supervising Echo"),
        )?;

        let echo = self.store.spawn_worker_with_profile(
            &op,
            &m1.id,
            Some(&cipher.id),
            Some("Echo"),
            Some("echo"),
            "Edge-case & failure checklist",
            "Check clock skew, token revocation, and offline restart recovery.",
            Some(ProviderPlan::Gemini),
            Some("gemini-4-neon"),
            Some(ReasoningEffort::Medium),
            None,
        )?;
        let _ = self.store.record_node_usage(
            &ws,
            &m1.id,
            Some(&echo.id),
            12_400,
            5_100,
            4_600,
            48_000,
            4_100,
            Some(21_800),
        );
        self.store.transition_worker(
            &op,
            &echo.id,
            WorkerTransition::Start,
            Some("Verifying edge cases"),
        )?;
        self.store.transition_worker(
            &op,
            &echo.id,
            WorkerTransition::FinishWork,
            Some("Checklist added to api-contract.md"),
        )?;

        let wren = self.store.spawn_worker_with_profile(
            &op,
            &m2.id,
            None,
            Some("Wren"),
            Some("wren"),
            "Collect onboarding questions",
            "Group recurring user questions into faq-draft.md.",
            Some(ProviderPlan::OpenCodeGo),
            Some("opencode-go/balanced"),
            Some(ReasoningEffort::Low),
            None,
        )?;
        let _ = self.store.record_node_usage(
            &ws,
            &m2.id,
            Some(&wren.id),
            5_800,
            2_900,
            1_200,
            19_000,
            1_900,
            Some(11_200),
        );
        self.store.transition_worker(
            &op,
            &wren.id,
            WorkerTransition::Start,
            Some("Summarizing onboarding questions"),
        )?;

        let now_ts = SystemClock.now();
        if let Ok(msg_1) = self.store.send_chat_message(
            &op,
            &m1.id,
            None,
            None,
            None,
            "Hey Nova, let's get the launch API contract and onboarding copy ready today.",
        ) {
            let _ = self.store.set_chat_message_timestamp(
                &ws,
                &msg_1.id,
                Timestamp::from_unix_secs(now_ts.unix_secs().saturating_sub(2 * 3600 + 18 * 60)),
            );
        }
        if let Ok(msg_2) = self.store.append_chat_reply(
            &ws,
            &m1.id,
            None,
            "Nova",
            "captain",
            "On it. I spun up Scout for the API & session spec and Quill for onboarding copy. Both are collaborating in our shared workspace (`brief.md` and `api-contract.md`).",
        ) {
            let _ = self.store.set_chat_message_timestamp(
                &ws,
                &msg_2.id,
                Timestamp::from_unix_secs(now_ts.unix_secs().saturating_sub(2 * 3600 + 17 * 60)),
            );
        }
        if let Ok(msg_3) = self.store.send_chat_message(
            &op,
            &m1.id,
            None,
            Some(&scout.id),
            Some(&m1.id),
            "API contract draft is in `api-contract.md`. I spun up Cipher to handle session rotation details so your thread stays quiet.",
        ) {
            let _ = self.store.set_chat_message_timestamp(
                &ws,
                &msg_3.id,
                Timestamp::from_unix_secs(now_ts.unix_secs().saturating_sub(95 * 60)),
            );
        }
        if let Ok(msg_4) = self.store.send_chat_message(
            &op,
            &m1.id,
            None,
            None,
            None,
            "Nice! Once Quill wraps the onboarding copy, let's do a quick review pass.",
        ) {
            let _ = self.store.set_chat_message_timestamp(
                &ws,
                &msg_4.id,
                Timestamp::from_unix_secs(now_ts.unix_secs().saturating_sub(4 * 60)),
            );
        }
        if let Ok(msg_5) = self.store.append_chat_reply(
            &ws,
            &m1.id,
            None,
            "Nova",
            "captain",
            "Will do. Quill finished the draft and posted one open question in your inbox, so we are ready whenever you give the nod.",
        ) {
            let _ = self.store.set_chat_message_timestamp(
                &ws,
                &msg_5.id,
                Timestamp::from_unix_secs(now_ts.unix_secs().saturating_sub(3 * 60)),
            );
        }

        let _ = self.store.send_chat_message(
            &op,
            &m1.id,
            Some(&cipher.id),
            Some(&scout.id),
            Some(&m1.id),
            "Draft the session rotation spec in `api-contract.md` and delegate revocation edge cases to Echo.",
        );
        let _ = self.store.send_chat_message(
            &op,
            &m1.id,
            Some(&scout.id),
            Some(&quill.id),
            Some(&m1.id),
            "Hey Scout, grabbed your endpoint list from `api-contract.md` and aligned the onboarding guide.",
        );
        let _ = self.store.send_chat_message(
            &op,
            &m1.id,
            Some(&scout.id),
            Some(&cipher.id),
            Some(&m1.id),
            "Session rotation rules are drafted. I delegated edge-case checks to Echo one level down.",
        );

        let _ = self.store.send_chat_message(
            &op,
            &m1.id,
            Some(&cipher.id),
            Some(&echo.id),
            Some(&m1.id),
            "Finished verifying clock skew and mid-flight revocation. Updated `launch-checklist.md` in the shared workspace.",
        );
        let _ = self.store.append_chat_reply(
            &ws,
            &m1.id,
            Some(&echo.id),
            "Echo",
            "worker",
            "All edge cases checked. My updates stay scoped to Cipher (my direct parent) so Nova never pays token overhead for deep sub-crewmate chatter.",
        );

        let _ = self.store.append_chat_reply(
            &ws,
            &m1.id,
            Some(&quill.id),
            "Quill",
            "worker",
            "Onboarding guide and release notes draft are ready. Coordinated directly with my sibling Scout via `api-contract.md`.",
        );

        let _ = self.store.append_chat_reply(
            &ws,
            &m2.id,
            None,
            "Atlas",
            "captain",
            "Ready to triage customer docs. Wren is compiling recurring questions into `faq-draft.md`.",
        );

        let cap_m1 = Principal::captain(ws, "demo-cap-token", m1.id.clone());
        let _ = self.store.send_mission_message(
            &cap_m1,
            &m2.id,
            Some(&m1.id),
            Some("corr-demo-sync"),
            0,
            "API contract is live in our shared workspace; let me know if docs need any provider examples.",
        );
        let _ = self.store.send_chat_message(
            &op,
            &m2.id,
            None,
            None,
            Some(&m1.id),
            "API contract is live; ping me if Docs & Support needs anything before launch.",
        );

        let _ = self.store.ask_inbox(
            &op,
            &m1.id,
            Some(&quill.id),
            InboxKind::Question,
            "Should the release notes highlight arbitrary crewmate nesting right in the top section?",
        );

        Ok(m1)
    }

    pub async fn start_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: &Worker,
    ) -> Result<Worker, CaptainError> {
        let shared_dir = self.store.shared_workspace_dir(&worker.mission_id);
        let _ = std::fs::create_dir_all(&shared_dir);

        if self.mode == RuntimeMode::SimulatedDemo {
            let started = self.store.transition_worker(
                principal,
                &worker.id,
                WorkerTransition::Start,
                Some(&format!(
                    "{} active on {}",
                    worker.name,
                    worker.provider.display_name()
                )),
            )?;
            let sim_sid = format!("{}-sim-{}", worker.provider.id(), worker.id.as_str());
            let _ = self.store.update_worker_session_and_log(
                &worker.workspace_id,
                &worker.id,
                Some(&sim_sid),
                Some(&format!("Started {} in shared workspace", worker.name)),
                Some(&format!("Working on: {}", worker.title)),
            );
            let _ = self.store.append_chat_reply(
                &worker.workspace_id,
                &worker.mission_id,
                Some(&worker.id),
                &worker.name,
                "worker",
                &format!(
                    "Joined at depth {}. Reviewing your instructions: \"{}\" (shared workspace ready).",
                    worker.depth, worker.prompt
                ),
            );
            if let Some(ref parent_wid) = worker.parent_worker_id
                && principal.worker_scope.as_ref() != Some(parent_wid)
            {
                self.notify_parent_of_assigned_crewmate(
                    principal, mission, worker, parent_wid, false, 1,
                )
                .await;
            }
            self.publish_latest_events(principal, 0);
            return Ok(started);
        }

        self.preflight_live_chat(&worker.workspace_id, worker.provider)?;
        let started = self.store.transition_worker(
            principal,
            &worker.id,
            WorkerTransition::Start,
            Some(&format!("active on {}", worker.provider.display_name())),
        )?;

        let system_principal =
            Principal::operator(worker.workspace_id.clone(), "system:supervisor");
        let (_, worker_token) = self.store.mint_token(
            &system_principal,
            &format!("worker-{}", worker.id.as_str()),
            ActorType::Worker,
            &format!("worker:{}", worker.id.as_str()),
            Some(&worker.mission_id),
            Some(&worker.id),
            Scope::worker_scopes(),
            Some(8 * 3600),
        )?;

        let parent_name = worker
            .parent_worker_id
            .as_ref()
            .and_then(|pid| self.store.get_worker(&system_principal, pid).ok())
            .map(|pw| pw.name);
        let reply_dest = match principal.actor_type {
            ActorType::Captain | ActorType::Worker => WorkerReplyDestination::Internal,
            _ => WorkerReplyDestination::Human,
        };
        let sys_prompt =
            self.render_node_system_prompt(mission, Some(worker), parent_name.as_deref(), None);
        let cmd_spec = build_start_command_with_system(
            worker.provider,
            &worker.model,
            worker.reasoning_effort,
            Some(&sys_prompt),
            &worker.prompt,
        );
        let account_exec = crate::live_probe::resolve_account_execution(
            &self.store,
            &worker.workspace_id,
            worker.provider,
            worker.account_id.as_ref(),
        );
        self.spawn_harness_task(
            worker.workspace_id.clone(),
            worker.mission_id.clone(),
            worker.id.clone(),
            worker.name.clone(),
            worker.provider,
            worker.model.clone(),
            false,
            None,
            shared_dir,
            cmd_spec.program,
            cmd_spec.args,
            None,
            worker_token,
            account_exec,
            reply_dest,
        );
        if let Some(ref parent_wid) = worker.parent_worker_id
            && principal.worker_scope.as_ref() != Some(parent_wid)
        {
            self.notify_parent_of_assigned_crewmate(
                principal, mission, worker, parent_wid, false, 1,
            )
            .await;
        }
        self.publish_latest_events(principal, 0);
        Ok(started)
    }

    fn resolve_assigner_identity(
        &self,
        principal: &Principal,
        sys_principal: &Principal,
        mission: &Mission,
    ) -> (String, Option<WorkerId>) {
        match principal.actor_type {
            ActorType::Captain => (mission.captain_name.clone(), None),
            ActorType::Worker => {
                let name = principal
                    .worker_scope
                    .as_ref()
                    .and_then(|wid| self.store.get_worker(sys_principal, wid).ok())
                    .map_or_else(|| "Ancestor".to_string(), |w| w.name);
                (name, principal.worker_scope.clone())
            }
            _ => ("Operator".to_string(), None),
        }
    }

    async fn notify_parent_of_assigned_crewmate(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        child: &Worker,
        parent_worker_id: &WorkerId,
        is_reassignment: bool,
        subtree_count: usize,
    ) -> bool {
        let sys_principal = Principal::operator(child.workspace_id.clone(), "system:supervisor");
        let Ok(parent_worker) = self.store.get_worker(&sys_principal, parent_worker_id) else {
            return false;
        };
        if parent_worker.state.is_terminal() {
            return false;
        }
        let (assigner_name, assigner_worker_id) =
            self.resolve_assigner_identity(principal, &sys_principal, mission);
        let chat_notice = if is_reassignment {
            format!(
                "Assigned crewmate {} ({}, now depth {}, title: \"{}\", {} node(s) in subtree) directly under you. Message them with `helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" --crewmate {} \"<msg>\"`.",
                child.name,
                child.id.as_str(),
                child.depth,
                child.title,
                subtree_count,
                child.id.as_str(),
            )
        } else {
            format!(
                "Spawned new sub-crewmate {} ({}, depth {}, title: \"{}\") directly under you. Message them with `helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" --crewmate {} \"<msg>\"`.",
                child.name,
                child.id.as_str(),
                child.depth,
                child.title,
                child.id.as_str(),
            )
        };
        if let Some(ref assigner_wid) = assigner_worker_id {
            let _ = self.store.append_agent_routed_reply(
                &child.workspace_id,
                &child.mission_id,
                assigner_wid,
                &assigner_name,
                &child.mission_id,
                Some(&parent_worker.id),
                &parent_worker.name,
                ChatRelation::ParentChild,
                &chat_notice,
            );
        } else {
            let _ = self.store.append_captain_routed_reply(
                &child.workspace_id,
                &child.mission_id,
                &assigner_name,
                &child.mission_id,
                Some(&parent_worker.id),
                &parent_worker.name,
                ChatRelation::ParentChild,
                &chat_notice,
            );
        }
        if self.mode == RuntimeMode::Live {
            let wake_prompt = if is_reassignment {
                format!(
                    "[Crewmate assignment from {assigner_name}] {assigner_name} assigned existing crewmate \"{}\" (id: {}, now depth {}, title: \"{}\", {} node(s) in subtree) directly under you. They are now your direct child. Message them via `helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" --crewmate {} \"<msg>\"`, or manage them with `helmroom crewmate spindown|kill|assign {}`. Private turn text is not delivered to agents; only send a `helmroom chat send` message if coordination is needed right now.",
                    child.name,
                    child.id.as_str(),
                    child.depth,
                    child.title,
                    subtree_count,
                    child.id.as_str(),
                    child.id.as_str(),
                )
            } else {
                format!(
                    "[Crewmate assignment from {assigner_name}] {assigner_name} spawned a new sub-crewmate directly under you: \"{}\" (id: {}, depth: {}, title: \"{}\", provider: {} / {}). Initial instructions given to {}: \"{}\". {} is already starting work as your direct child. Message them via `helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" --crewmate {} \"<msg>\"`, or manage them with `helmroom crewmate spindown|kill|assign {}`. Private turn text is not delivered to agents; only send a `helmroom chat send` message if coordination is needed right now.",
                    child.name,
                    child.id.as_str(),
                    child.depth,
                    child.title,
                    child.provider.display_name(),
                    child.model,
                    child.name,
                    truncate_preview(&child.prompt, 240),
                    child.name,
                    child.id.as_str(),
                    child.id.as_str(),
                )
            };
            let _ = self
                .steer_worker_execution_tagged(
                    &sys_principal,
                    &parent_worker,
                    &wake_prompt,
                    WorkerReplyDestination::Internal,
                    QueuedTurnKind::PeerMessage,
                    assigner_name,
                )
                .await;
        }
        true
    }

    pub async fn reassign_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        target_worker_id: &WorkerId,
        new_parent_worker_id: Option<&WorkerId>,
    ) -> Result<ReassignWorkerResponse, CaptainError> {
        let (worker, previous_parent_worker_id, updated_subtree_count) = self
            .store
            .reassign_worker_parent(principal, target_worker_id, new_parent_worker_id)?;
        let sys_principal = Principal::operator(worker.workspace_id.clone(), "system:supervisor");
        let mission = self.store.get_mission(&sys_principal, &worker.mission_id)?;
        let changed = previous_parent_worker_id != worker.parent_worker_id;

        let mut notified_parent = false;
        if changed {
            if let Some(ref np_id) = worker.parent_worker_id
                && principal.worker_scope.as_ref() != Some(np_id)
            {
                notified_parent = self
                    .notify_parent_of_assigned_crewmate(
                        principal,
                        &mission,
                        &worker,
                        np_id,
                        true,
                        updated_subtree_count,
                    )
                    .await;
            }
            if !worker.state.is_terminal() && principal.worker_scope.as_ref() != Some(&worker.id) {
                let (assigner_name, assigner_worker_id) =
                    self.resolve_assigner_identity(principal, &sys_principal, &mission);
                let (new_parent_label, reply_cmd) = if let Some(ref np_id) = worker.parent_worker_id
                {
                    let np_name = self
                        .store
                        .get_worker(&sys_principal, np_id)
                        .map_or_else(|_| np_id.as_str().to_string(), |w| w.name);
                    (
                        format!("crewmate \"{np_name}\" (id: {})", np_id.as_str()),
                        format!(
                            "helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" --crewmate {} \"<msg>\"",
                            np_id.as_str()
                        ),
                    )
                } else {
                    (
                        format!("Captain \"{}\"", mission.captain_name),
                        "helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" \"<msg>\"".to_string(),
                    )
                };
                let child_notice = format!(
                    "You were reassigned under {new_parent_label} (now depth {}). Message your new parent with `{reply_cmd}`.",
                    worker.depth
                );
                if let Some(ref assigner_wid) = assigner_worker_id {
                    let _ = self.store.append_agent_routed_reply(
                        &worker.workspace_id,
                        &worker.mission_id,
                        assigner_wid,
                        &assigner_name,
                        &worker.mission_id,
                        Some(&worker.id),
                        &worker.name,
                        ChatRelation::ParentChild,
                        &child_notice,
                    );
                } else {
                    let _ = self.store.append_captain_routed_reply(
                        &worker.workspace_id,
                        &worker.mission_id,
                        &assigner_name,
                        &worker.mission_id,
                        Some(&worker.id),
                        &worker.name,
                        ChatRelation::ParentChild,
                        &child_notice,
                    );
                }
                if self.mode == RuntimeMode::Live {
                    let child_wake = format!(
                        "[Reassignment notice from {assigner_name}] You have been reassigned under {new_parent_label} (now depth {}). Report updates and questions to your new parent via `{reply_cmd}`. Private turn text is not delivered to agents; only send a `helmroom chat send` message if coordination is needed right now.",
                        worker.depth
                    );
                    let _ = self
                        .steer_worker_execution_tagged(
                            &sys_principal,
                            &worker,
                            &child_wake,
                            WorkerReplyDestination::Internal,
                            QueuedTurnKind::PeerMessage,
                            assigner_name,
                        )
                        .await;
                }
            }
        }

        self.publish_latest_events(principal, 0);
        Ok(ReassignWorkerResponse {
            worker,
            previous_parent_worker_id,
            updated_subtree_count,
            notified_parent,
        })
    }

    pub async fn reply_to_human_chat(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: Option<&Worker>,
        user_message: &str,
        attachments: &[ChatAttachment],
    ) -> Result<(), CaptainError> {
        if worker.is_none() {
            self.reset_peer_wake_streaks_for(&mission.id);
        }
        let delivered_message = format_chat_prompt_with_attachments(user_message, attachments);
        let ws = &mission.workspace_id;
        if self.mode == RuntimeMode::SimulatedDemo {
            let prompt_tokens = u64::try_from(delivered_message.len())
                .unwrap_or(80)
                .saturating_mul(3)
                .max(240);
            let cache_read = prompt_tokens.saturating_mul(4);
            let effort = worker.map_or(mission.captain_reasoning, |w| w.reasoning_effort);
            let reasoning_tokens = match effort {
                ReasoningEffort::Off => 0,
                ReasoningEffort::Minimal => 90,
                ReasoningEffort::Low => 260,
                ReasoningEffort::Medium => 740,
                ReasoningEffort::High => 1_680,
                ReasoningEffort::Xhigh => 2_400,
                ReasoningEffort::Max => 3_200,
            };
            let output_tokens = 320 + reasoning_tokens;
            let preview_src = if user_message.trim().is_empty() {
                delivered_message.as_str()
            } else {
                user_message
            };
            if let Some(w) = worker {
                let reply = format!(
                    "Got it, focusing on \"{}\". Running on {} ({}, reasoning: {}). I can check plan usage and spin up a nested sub-crewmate if you want to split this further.",
                    truncate_preview(preview_src, 90),
                    w.provider.display_name(),
                    w.model,
                    w.reasoning_effort.as_str(),
                );
                let _ = self.store.append_chat_reply(
                    ws,
                    &mission.id,
                    Some(&w.id),
                    &w.name,
                    "worker",
                    &reply,
                );
                let next_ctx = w
                    .usage
                    .context_tokens
                    .saturating_add(prompt_tokens)
                    .saturating_add(output_tokens);
                let _ = self.store.record_node_usage(
                    ws,
                    &mission.id,
                    Some(&w.id),
                    prompt_tokens,
                    output_tokens,
                    reasoning_tokens,
                    cache_read,
                    180,
                    Some(next_ctx),
                );
            } else {
                let reply = format!(
                    "Understood: \"{}\". Running on {} ({}, reasoning: {}). I will coordinate with my direct crewmates and keep shared workspace notes updated.",
                    truncate_preview(preview_src, 90),
                    mission.captain_provider.display_name(),
                    mission.captain_model,
                    mission.captain_reasoning.as_str(),
                );
                let _ = self.store.append_chat_reply(
                    ws,
                    &mission.id,
                    None,
                    &mission.captain_name,
                    "captain",
                    &reply,
                );
                let next_ctx = mission
                    .usage
                    .context_tokens
                    .saturating_add(prompt_tokens)
                    .saturating_add(output_tokens);
                let _ = self.store.record_node_usage(
                    ws,
                    &mission.id,
                    None,
                    prompt_tokens,
                    output_tokens,
                    reasoning_tokens,
                    cache_read,
                    220,
                    Some(next_ctx),
                );
            }
            self.publish_latest_events(principal, 0);
            return Ok(());
        }

        if let Some(w) = worker {
            self.steer_worker_execution(principal, w, &delivered_message)
                .await?;
        } else {
            self.preflight_live_chat(ws, mission.captain_provider)?;
            self.enqueue_captain_turn(
                ws.clone(),
                mission.id.clone(),
                QueuedTurnKind::Human,
                "You".to_string(),
                delivered_message,
                WorkerReplyDestination::Human,
                None,
                None,
            );
        }
        Ok(())
    }

    pub async fn steer_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        worker: &Worker,
        message: &str,
    ) -> Result<Worker, CaptainError> {
        self.steer_worker_execution_with_dest(
            principal,
            worker,
            message,
            WorkerReplyDestination::Human,
        )
        .await
    }

    pub async fn steer_worker_execution_with_dest(
        self: &Arc<Self>,
        principal: &Principal,
        worker: &Worker,
        message: &str,
        reply_dest: WorkerReplyDestination,
    ) -> Result<Worker, CaptainError> {
        let (kind, sender) = match &reply_dest {
            WorkerReplyDestination::Human => (QueuedTurnKind::Human, "You".to_string()),
            WorkerReplyDestination::Internal => (QueuedTurnKind::PeerMessage, "Peer".to_string()),
            WorkerReplyDestination::Agent { .. } => {
                (QueuedTurnKind::AdminInterject, "Admin".to_string())
            }
        };
        self.steer_worker_execution_tagged(principal, worker, message, reply_dest, kind, sender)
            .await
    }

    pub async fn steer_worker_execution_tagged(
        self: &Arc<Self>,
        principal: &Principal,
        worker: &Worker,
        message: &str,
        reply_dest: WorkerReplyDestination,
        kind: QueuedTurnKind,
        sender: String,
    ) -> Result<Worker, CaptainError> {
        let updated = if matches!(
            worker.state,
            WorkerState::NeedsHuman | WorkerState::ReadyForReview
        ) {
            self.store.transition_worker(
                principal,
                &worker.id,
                WorkerTransition::Steer,
                Some(&format!("steered: {message}")),
            )?
        } else {
            worker.clone()
        };

        if self.mode == RuntimeMode::SimulatedDemo {
            let _ = self.store.update_worker_session_and_log(
                &worker.workspace_id,
                &worker.id,
                None,
                Some(&format!("Resumed session with: {message}")),
                Some(&format!("Updated after steering: {message}")),
            );
            if !matches!(reply_dest, WorkerReplyDestination::Internal) {
                let _ = self.store.append_chat_reply(
                    &worker.workspace_id,
                    &worker.mission_id,
                    Some(&worker.id),
                    &worker.name,
                    "worker",
                    &format!("Applied your guidance: \"{message}\"."),
                );
            }
            let ready = if updated.state == WorkerState::Running {
                self.store.transition_worker(
                    principal,
                    &worker.id,
                    WorkerTransition::FinishWork,
                    Some(&format!("Updated after steering: {message}")),
                )?
            } else {
                updated
            };
            self.publish_latest_events(principal, 0);
            return Ok(ready);
        }

        self.preflight_live_chat(&worker.workspace_id, worker.provider)?;
        self.enqueue_worker_turn(
            worker.workspace_id.clone(),
            worker.mission_id.clone(),
            worker.id.clone(),
            kind,
            sender,
            message.to_string(),
            reply_dest,
        );
        Ok(updated)
    }

    pub async fn merge_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        _mission: &Mission,
        worker: &Worker,
    ) -> Result<Worker, CaptainError> {
        principal.require_human_merge()?;
        if worker.state != WorkerState::ReadyForReview {
            return Err(CaptainError::new(
                ErrorCode::InvalidTransition,
                format!(
                    "Worker '{}' is '{}' and must be ready_for_review before completing.",
                    worker.id.as_str(),
                    worker.state.as_str()
                ),
                "Wait for the worker to finish before marking complete.",
            ));
        }

        let merged = self.store.transition_worker(
            principal,
            &worker.id,
            WorkerTransition::Merge,
            Some("completed and signed off by operator"),
        )?;
        self.publish_latest_events(principal, 0);
        Ok(merged)
    }

    async fn terminate_worker_pids(
        &self,
        mission_id: &MissionId,
        worker_ids: &[WorkerId],
        hard: bool,
    ) {
        for wid in worker_ids {
            let key = run_state_key(mission_id, Some(wid));
            let mut inboxes = self.agent_inboxes.lock();
            self.bump_stop_epoch(&key);
            inboxes.remove(&key);
        }
        let mut pids = Vec::new();
        {
            let mut guard = self.running_pids.lock();
            for wid in worker_ids {
                if let Some(pid) = guard.remove(wid) {
                    pids.push(pid);
                }
            }
        }
        if let Ok(persisted_pids) = self.store.cancel_agent_runs_for_workers(worker_ids) {
            for pid in persisted_pids {
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        for wid in worker_ids {
            self.clear_worker_explicit_reported(wid);
            self.clear_run_state(mission_id, Some(wid));
        }
        self.stop_sandbox_runs(mission_id, worker_ids, false).await;
        for pid in &pids {
            kill_process_tree(*pid, hard).await;
        }
        self.slot_notify.notify_waiters();
    }

    pub async fn stop_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: &Worker,
    ) -> Result<Worker, CaptainError> {
        let (_, subtree) = self
            .store
            .resolve_authorized_worker_subtree(principal, &worker.id)?;
        let subtree_ids: Vec<WorkerId> = subtree.iter().map(|w| w.id.clone()).collect();
        self.terminate_worker_pids(&mission.id, &subtree_ids, true)
            .await;
        let (stopped, aborted_ids) =
            self.store
                .abort_worker_subtree(principal, &worker.id, "hard killed")?;
        // why: a crewmate spawned while the others were being killed is only known after the abort
        self.terminate_worker_pids(&mission.id, &aborted_ids, true)
            .await;
        self.publish_latest_events(principal, 0);
        Ok(stopped)
    }

    pub async fn cancel_captain_turn(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        mode: CancelTurnMode,
    ) -> Result<AgentRunStatus, CaptainError> {
        let key = run_state_key(&mission.id, None);
        if mode == CancelTurnMode::ClearAutoBacklog {
            self.pending_crew_reports.lock().remove(&mission.id);
            {
                let mut inboxes = self.agent_inboxes.lock();
                if let Some(inbox) = inboxes.get_mut(&key) {
                    inbox.items.retain(|i| {
                        matches!(
                            i.kind,
                            QueuedTurnKind::Human | QueuedTurnKind::AdminInterject
                        )
                    });
                    if inbox.items.is_empty() && !inbox.draining {
                        inboxes.remove(&key);
                    }
                }
            }
            self.refresh_run_state_queue_fields(&mission.workspace_id, &mission.id, None);
            let (cur_state, _) = self.get_mission_run_states(mission, &[]);
            self.publish_latest_events(principal, 0);
            return Ok(cur_state);
        }

        match mode {
            CancelTurnMode::StopAll => {
                self.pending_crew_reports.lock().remove(&mission.id);
                let mut inboxes = self.agent_inboxes.lock();
                self.bump_stop_epoch(&key);
                if let Some(inbox) = inboxes.get_mut(&key) {
                    inbox.items.clear();
                    if !inbox.draining {
                        inboxes.remove(&key);
                    }
                }
            }
            CancelTurnMode::DeliverHumanOnly => {
                self.pending_crew_reports.lock().remove(&mission.id);
                let mut inboxes = self.agent_inboxes.lock();
                self.bump_stop_epoch(&key);
                if let Some(inbox) = inboxes.get_mut(&key) {
                    inbox.items.retain(|i| {
                        matches!(
                            i.kind,
                            QueuedTurnKind::Human | QueuedTurnKind::AdminInterject
                        )
                    });
                }
            }
            CancelTurnMode::DeliverQueued => {
                self.fold_pending_crew_reports_into_inbox(&mission.workspace_id, &mission.id);
                let _inboxes = self.agent_inboxes.lock();
                self.bump_stop_epoch(&key);
            }
            CancelTurnMode::ClearAutoBacklog => unreachable!(),
        }

        let mut pids = Vec::new();
        if let Some(pid) = self.captain_pids.lock().remove(&mission.id)
            && pid > 0
        {
            pids.push(pid);
        }
        if let Ok(db_pids) = self.store.cancel_agent_runs_for_captain(&mission.id) {
            for pid in db_pids {
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        self.stop_sandbox_runs(&mission.id, &[], true).await;
        for pid in &pids {
            kill_process_tree(*pid, true).await;
        }

        let (has_kept_items, should_spawn_drainer) = {
            let mut inboxes = self.agent_inboxes.lock();
            if let Some(inbox) = inboxes.get_mut(&key) {
                let has_items = !inbox.items.is_empty();
                let spawn = has_items && !inbox.draining;
                if spawn {
                    inbox.draining = true;
                }
                (has_items, spawn)
            } else {
                (false, false)
            }
        };

        if should_spawn_drainer {
            self.spawn_captain_inbox_drainer(mission.workspace_id.clone(), mission.id.clone());
        }

        if has_kept_items {
            let now = SystemClock.now();
            let starting = AgentRunStatus {
                phase: "starting".to_string(),
                detail: "Delivering queued messages...".to_string(),
                provider: mission.captain_provider,
                model: mission.captain_model.clone(),
                session_active: mission.captain_session_id.is_some(),
                updated_at: now,
                started_at: Some(now),
                pid: None,
                last_activity_at: Some(now),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: None,
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            };
            self.set_run_state(&mission.workspace_id, &mission.id, None, starting);
            let (cur_state, _) = self.get_mission_run_states(mission, &[]);
            self.publish_latest_events(principal, 0);
            return Ok(cur_state);
        }

        let mut idle = AgentRunStatus::idle(
            mission.captain_provider,
            &mission.captain_model,
            mission.captain_session_id.is_some(),
            SystemClock.now(),
        );
        idle.set_cache_telemetry(mission.cache_telemetry());
        self.set_run_state(&mission.workspace_id, &mission.id, None, idle.clone());
        self.publish_latest_events(principal, 0);
        Ok(idle)
    }

    pub async fn cancel_worker_turn(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: &Worker,
        mode: CancelTurnMode,
    ) -> Result<AgentRunStatus, CaptainError> {
        let key = run_state_key(&mission.id, Some(&worker.id));
        if mode == CancelTurnMode::ClearAutoBacklog {
            {
                let mut inboxes = self.agent_inboxes.lock();
                if let Some(inbox) = inboxes.get_mut(&key) {
                    inbox.items.retain(|i| {
                        matches!(
                            i.kind,
                            QueuedTurnKind::Human | QueuedTurnKind::AdminInterject
                        )
                    });
                    if inbox.items.is_empty() && !inbox.draining {
                        inboxes.remove(&key);
                    }
                }
            }
            self.refresh_run_state_queue_fields(
                &mission.workspace_id,
                &mission.id,
                Some(&worker.id),
            );
            let (_, w_states) = self.get_mission_run_states(mission, std::slice::from_ref(worker));
            let cur_state = w_states
                .get(worker.id.as_str())
                .cloned()
                .unwrap_or_else(|| {
                    AgentRunStatus::idle(
                        worker.provider,
                        &worker.model,
                        worker.session_id.is_some(),
                        SystemClock.now(),
                    )
                });
            self.publish_latest_events(principal, 0);
            return Ok(cur_state);
        }

        match mode {
            CancelTurnMode::StopAll => {
                let mut inboxes = self.agent_inboxes.lock();
                self.bump_stop_epoch(&key);
                if let Some(inbox) = inboxes.get_mut(&key) {
                    inbox.items.clear();
                    if !inbox.draining {
                        inboxes.remove(&key);
                    }
                }
            }
            CancelTurnMode::DeliverHumanOnly => {
                let mut inboxes = self.agent_inboxes.lock();
                self.bump_stop_epoch(&key);
                if let Some(inbox) = inboxes.get_mut(&key) {
                    inbox.items.retain(|i| {
                        matches!(
                            i.kind,
                            QueuedTurnKind::Human | QueuedTurnKind::AdminInterject
                        )
                    });
                }
            }
            CancelTurnMode::DeliverQueued => {
                let _inboxes = self.agent_inboxes.lock();
                self.bump_stop_epoch(&key);
            }
            CancelTurnMode::ClearAutoBacklog => unreachable!(),
        }

        self.clear_worker_explicit_reported(&worker.id);
        let mut pids = Vec::new();
        if let Some(pid) = self.running_pids.lock().remove(&worker.id)
            && pid > 0
        {
            pids.push(pid);
        }
        if let Ok(db_pids) = self
            .store
            .cancel_agent_runs_for_workers(std::slice::from_ref(&worker.id))
        {
            for pid in db_pids {
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        self.stop_sandbox_runs(&worker.mission_id, std::slice::from_ref(&worker.id), false)
            .await;
        for pid in &pids {
            kill_process_tree(*pid, true).await;
        }

        let (has_kept_items, should_spawn_drainer) = {
            let mut inboxes = self.agent_inboxes.lock();
            if let Some(inbox) = inboxes.get_mut(&key) {
                let has_items = !inbox.items.is_empty();
                let spawn = has_items && !inbox.draining;
                if spawn {
                    inbox.draining = true;
                }
                (has_items, spawn)
            } else {
                (false, false)
            }
        };

        if should_spawn_drainer {
            self.spawn_worker_inbox_drainer(
                mission.workspace_id.clone(),
                mission.id.clone(),
                worker.id.clone(),
            );
        }

        self.slot_notify.notify_waiters();

        if has_kept_items {
            let now = SystemClock.now();
            let starting = AgentRunStatus {
                phase: "starting".to_string(),
                detail: "Delivering queued messages...".to_string(),
                provider: worker.provider,
                model: worker.model.clone(),
                session_active: worker.session_id.is_some(),
                updated_at: now,
                started_at: Some(now),
                pid: None,
                last_activity_at: Some(now),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: None,
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            };
            self.set_run_state(
                &mission.workspace_id,
                &mission.id,
                Some(&worker.id),
                starting,
            );
            let (_, w_states) = self.get_mission_run_states(mission, std::slice::from_ref(worker));
            let cur_state = w_states
                .get(worker.id.as_str())
                .cloned()
                .unwrap_or_else(|| {
                    AgentRunStatus::idle(
                        worker.provider,
                        &worker.model,
                        worker.session_id.is_some(),
                        SystemClock.now(),
                    )
                });
            self.publish_latest_events(principal, 0);
            return Ok(cur_state);
        }

        if matches!(worker.state, WorkerState::Running | WorkerState::Queued) {
            let sys = Principal::operator(mission.workspace_id.clone(), "system:supervisor");
            let _ = self.store.transition_worker(
                &sys,
                &worker.id,
                WorkerTransition::FinishWork,
                Some("Turn stopped by operator"),
            );
        }
        let mut idle = AgentRunStatus::idle(
            worker.provider,
            &worker.model,
            worker.session_id.is_some(),
            SystemClock.now(),
        );
        idle.set_cache_telemetry(worker.cache_telemetry());
        self.set_run_state(
            &mission.workspace_id,
            &mission.id,
            Some(&worker.id),
            idle.clone(),
        );
        self.publish_latest_events(principal, 0);
        Ok(idle)
    }

    pub async fn delete_mission_execution(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
    ) -> Result<(String, usize), CaptainError> {
        let sys = Principal::operator(mission.workspace_id.clone(), "system:supervisor");
        let worker_ids: Vec<WorkerId> = self
            .store
            .list_workers(&sys, Some(&mission.id))
            .unwrap_or_default()
            .into_iter()
            .map(|w| w.id)
            .collect();
        if !worker_ids.is_empty() {
            self.terminate_worker_pids(&mission.id, &worker_ids, true)
                .await;
        }
        self.terminate_captain(&mission.id).await;

        // why: the instance rows go away with the Captain, so they are read first; the VMs are destroyed only once the store allowed the delete
        let sandboxes = self
            .sandboxes()
            .filter(|manager| manager.has_profiles())
            .cloned();
        let owned_vms = sandboxes
            .as_ref()
            .map(|manager| manager.instances_of_mission(&mission.workspace_id, &mission.id))
            .unwrap_or_default();
        let deleted = self.store.delete_mission(principal, &mission.id)?;
        self.terminals.stop_mission(&mission.id).await;
        if let Some(manager) = sandboxes {
            manager.destroy_collected(owned_vms).await;
        }
        self.slot_notify.notify_waiters();
        self.publish_latest_events(principal, 0);
        Ok(deleted)
    }

    #[allow(clippy::too_many_lines)]
    pub async fn spindown_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: &Worker,
        reason: Option<&str>,
    ) -> Result<SpindownWorkerResponse, CaptainError> {
        let ws = &mission.workspace_id;
        let (_, subtree) = self
            .store
            .resolve_authorized_worker_subtree(principal, &worker.id)?;
        let reason_clean = reason.map(str::trim).filter(|s| !s.is_empty());
        let mut handoffs = Vec::new();
        let active_nodes: Vec<Worker> = subtree
            .iter()
            .filter(|w| !w.state.is_terminal())
            .cloned()
            .collect();

        if self.mode == RuntimeMode::SimulatedDemo {
            for node in &active_nodes {
                let summary = match reason_clean {
                    Some(why) => format!(
                        "- Completed current scope for \"{}\".\n- Reason: {why}.\n- Shared workspace notes are saved; ready to spin down.",
                        node.title
                    ),
                    None => format!(
                        "- Completed current scope for \"{}\".\n- Shared workspace notes are saved; ready to spin down.",
                        node.title
                    ),
                };
                let _ = self.store.update_worker_session_and_log(
                    ws,
                    &node.id,
                    None,
                    Some("Friendly spin-down handoff completed"),
                    Some(&summary),
                );
                let _ = self.store.append_chat_reply(
                    ws,
                    &mission.id,
                    Some(&node.id),
                    &node.name,
                    "worker",
                    &summary,
                );
                let _ = self.store.post_spindown_handoff_to_parent(
                    ws,
                    &mission.id,
                    node.parent_worker_id.as_ref(),
                    node,
                    &summary,
                );
                handoffs.push(WorkerHandoffSummary {
                    worker_id: node.id.clone(),
                    name: node.name.clone(),
                    depth: node.depth,
                    summary,
                });
            }
            let subtree_ids: Vec<WorkerId> = subtree.iter().map(|w| w.id.clone()).collect();
            self.terminate_worker_pids(&mission.id, &subtree_ids, false)
                .await;
            let (stopped_worker, stopped_ids) =
                self.store
                    .abort_worker_subtree(principal, &worker.id, "friendly spin-down")?;
            self.publish_latest_events(principal, 0);
            return Ok(SpindownWorkerResponse {
                worker: stopped_worker,
                stopped_ids,
                handoffs,
            });
        }

        let shared_dir = self.store.shared_workspace_dir(&mission.id);
        let _ = std::fs::create_dir_all(&shared_dir);
        let system_principal = Principal::operator(ws.clone(), "system:supervisor");
        // why: messages still queued for these crewmates would start new turns next to the handoff
        for node in &active_nodes {
            let key = run_state_key(&mission.id, Some(&node.id));
            let mut inboxes = self.agent_inboxes.lock();
            self.bump_stop_epoch(&key);
            if let Some(inbox) = inboxes.get_mut(&key) {
                inbox.items.clear();
            }
        }
        for node in &active_nodes {
            let mut kill_pids = Vec::new();
            if let Some(pid_val) = self.running_pids.lock().remove(&node.id) {
                kill_pids.push(pid_val);
            }
            if let Ok(persisted) = self
                .store
                .cancel_agent_runs_for_workers(std::slice::from_ref(&node.id))
            {
                for pid_val in persisted {
                    if !kill_pids.contains(&pid_val) {
                        kill_pids.push(pid_val);
                    }
                }
            }
            self.stop_sandbox_runs(&mission.id, std::slice::from_ref(&node.id), false)
                .await;
            for pid_val in kill_pids {
                kill_process_tree(pid_val, false).await;
            }
            let prompt_note = match reason_clean {
                Some(why) => format!(
                    "You are being spun down cleanly by {} (reason: {why}). Produce a concise handoff note (under 160 words) covering: (1) what you completed, (2) files created or updated in $HELMROOM_SHARED_DIR, (3) anything unfinished or next steps for your parent. Output concise bullet points only.",
                    principal.actor_id
                ),
                None => format!(
                    "You are being spun down cleanly by {}. Produce a concise handoff note (under 160 words) covering: (1) what you completed, (2) files created or updated in $HELMROOM_SHARED_DIR, (3) anything unfinished or next steps for your parent. Output concise bullet points only.",
                    principal.actor_id
                ),
            };
            let summary = if self.preflight_live_chat(ws, node.provider).is_ok() {
                let fresh_prompt = self.build_fresh_session_handoff(
                    &system_principal,
                    &mission.id,
                    Some(&node.id),
                    &prompt_note,
                );
                let fresh_cmd = build_start_command_with_system(
                    node.provider,
                    &node.model,
                    ReasoningEffort::Low,
                    None,
                    &fresh_prompt,
                );
                let (cmd_spec, fallback_args) = match node.session_id.as_deref() {
                    Some(sid) => (
                        build_resume_command_with_system(
                            node.provider,
                            &node.model,
                            ReasoningEffort::Low,
                            sid,
                            None,
                            &prompt_note,
                        ),
                        Some(fresh_cmd.args),
                    ),
                    None => (fresh_cmd, None),
                };
                let account_exec = crate::live_probe::resolve_account_execution(
                    &self.store,
                    ws,
                    node.provider,
                    node.account_id.as_ref(),
                );
                let resolved = account_exec
                    .binary
                    .unwrap_or_else(|| PathBuf::from(cmd_spec.program));
                let account_envs = account_exec.envs;
                let base_envs: Vec<(String, String)> = build_agent_base_envs(
                    "",
                    &self.daemon_url,
                    mission.id.as_str(),
                    Some(node.id.as_str()),
                    &shared_dir,
                    &self.store.skills_dir(),
                    None,
                    None,
                )
                .into_iter()
                // why: a handoff only writes a note, so it gets no token to act with
                .filter(|(_, value)| !value.is_empty())
                .collect();
                let handoff_started = self.store.now();
                let mut state_target = RunStateTarget {
                    sup: self,
                    workspace_id: ws,
                    mission_id: &mission.id,
                    worker_id: Some(&node.id),
                    provider: node.provider,
                    model: &node.model,
                    session_active: node.session_id.is_some(),
                    started_at: handoff_started,
                    pid_atom: Arc::new(AtomicU32::new(0)),
                    last_activity_at: Arc::new(AtomicI64::new(handoff_started.unix_secs())),
                };
                state_target.set("thinking", "Wrapping up handoff...");
                let first = tokio::time::timeout(
                    std::time::Duration::from_secs(25),
                    run_harness_once(
                        &resolved,
                        &cmd_spec.args,
                        &shared_dir,
                        node.provider,
                        &base_envs,
                        &account_envs,
                        None,
                        &mut state_target,
                    ),
                )
                .await;
                let mut outcome_opt = match first {
                    Ok(Ok(out)) => Some(out),
                    _ => None,
                };
                if let Some(ref out) = outcome_opt
                    && let Some(fresh_args) = fallback_args
                    && should_retry_without_session(out)
                    && let Ok(Ok(retried)) = tokio::time::timeout(
                        std::time::Duration::from_secs(25),
                        run_harness_once(
                            &resolved,
                            &fresh_args,
                            &shared_dir,
                            node.provider,
                            &base_envs,
                            &account_envs,
                            None,
                            &mut state_target,
                        ),
                    )
                    .await
                {
                    outcome_opt = Some(retried);
                }
                match outcome_opt {
                    Some(out) if out.succeeded_cleanly() => {
                        let txt = resolve_harness_reply(
                            node.provider,
                            cmd_spec.program,
                            &out.final_reply,
                            &out.failure_reason,
                            &out.delta_buf,
                            &out.plain_lines,
                            &out.stderr_raw,
                            &out.raw_error_json,
                            out.exit_code,
                            state_target.session_active,
                        );
                        if txt.trim().is_empty() {
                            format!("Spun down cleanly (last summary: {}).", node.last_summary)
                        } else {
                            txt
                        }
                    }
                    _ => {
                        if node.last_summary.trim().is_empty() {
                            "Spun down cleanly (no handoff response before timeout).".to_string()
                        } else {
                            format!("Spun down cleanly. Last summary: {}", node.last_summary)
                        }
                    }
                }
            } else if node.last_summary.trim().is_empty() {
                "Spun down cleanly (provider plan offline).".to_string()
            } else {
                format!("Spun down cleanly. Last summary: {}", node.last_summary)
            };

            let _ = self.store.update_worker_session_and_log(
                ws,
                &node.id,
                None,
                Some("Friendly spin-down handoff recorded"),
                Some(&summary),
            );
            let _ = self.store.append_chat_reply(
                ws,
                &mission.id,
                Some(&node.id),
                &node.name,
                "worker",
                &summary,
            );
            let _ = self.store.post_spindown_handoff_to_parent(
                ws,
                &mission.id,
                node.parent_worker_id.as_ref(),
                node,
                &summary,
            );
            handoffs.push(WorkerHandoffSummary {
                worker_id: node.id.clone(),
                name: node.name.clone(),
                depth: node.depth,
                summary,
            });
        }

        let subtree_ids: Vec<WorkerId> = subtree.iter().map(|w| w.id.clone()).collect();
        self.terminate_worker_pids(&mission.id, &subtree_ids, false)
            .await;
        let (stopped_worker, stopped_ids) =
            self.store
                .abort_worker_subtree(principal, &worker.id, "friendly spin-down")?;
        self.terminate_worker_pids(&mission.id, &stopped_ids, true)
            .await;
        self.publish_latest_events(principal, 0);
        Ok(SpindownWorkerResponse {
            worker: stopped_worker,
            stopped_ids,
            handoffs,
        })
    }

    pub async fn destroy_worker_execution(
        self: &Arc<Self>,
        principal: &Principal,
        worker: &Worker,
    ) -> Result<DestroyWorkerResponse, CaptainError> {
        let (_, subtree) = self
            .store
            .resolve_authorized_worker_subtree(principal, &worker.id)?;
        let subtree_ids: Vec<WorkerId> = subtree.iter().map(|w| w.id.clone()).collect();
        self.terminate_worker_pids(&worker.mission_id, &subtree_ids, true)
            .await;
        // why: the instance rows go away with the crewmates, so they are read first; the VMs are destroyed only once the store allowed the removal
        let sandboxes = self
            .sandboxes()
            .filter(|manager| manager.has_profiles())
            .cloned();
        let owned_vms = sandboxes
            .as_ref()
            .map(|manager| manager.instances_of_workers(&worker.workspace_id, &subtree_ids))
            .unwrap_or_default();
        let (_, deleted_ids) = self.store.destroy_worker_subtree(principal, &worker.id)?;
        self.terminate_worker_pids(&worker.mission_id, &deleted_ids, true)
            .await;
        if let Some(manager) = sandboxes {
            manager.destroy_collected(owned_vms).await;
        }
        self.publish_latest_events(principal, 0);
        Ok(DestroyWorkerResponse {
            count: deleted_ids.len(),
            deleted_ids,
        })
    }

    pub fn clear_context(
        &self,
        principal: &Principal,
        mission: &Mission,
        worker: Option<&Worker>,
    ) -> Result<ChatMessage, CaptainError> {
        let wid = worker.map(|w| &w.id);
        self.clear_run_state(&mission.id, wid);
        self.last_skills_fingerprints
            .lock()
            .remove(&run_state_key(&mission.id, wid));
        let msg = self.store.reset_node_context_and_checkpoint(
            &mission.workspace_id,
            &mission.id,
            wid,
            "Context cleared",
            "Fresh session started. Earlier messages remain visible above but are no longer loaded in model context.",
            0,
            "context.cleared",
        )?;
        self.publish_latest_events(principal, 0);
        Ok(msg)
    }

    #[allow(clippy::too_many_lines)]
    pub async fn compact_context(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: Option<&Worker>,
    ) -> Result<ChatMessage, CaptainError> {
        let ws = &mission.workspace_id;
        let wid = worker.map(|w| &w.id);
        let provider = worker.map_or(mission.captain_provider, |w| w.provider);
        let model = worker.map_or(mission.captain_model.as_str(), |w| w.model.as_str());
        let account_id = worker.map_or(mission.account_id.as_ref(), |w| w.account_id.as_ref());
        let session_id = worker.map_or(mission.captain_session_id.as_deref(), |w| {
            w.session_id.as_deref()
        });

        if self.mode == RuntimeMode::SimulatedDemo {
            let history = self
                .store
                .list_chat_messages(principal, &mission.id, wid)
                .unwrap_or_default();
            let recent_start = history
                .iter()
                .rposition(|m| m.relation == ChatRelation::ContextCheckpoint)
                .map_or(0, |i| i + 1);
            let mut bullets = vec![format!(
                "- Goal: {}",
                if let Some(w) = worker {
                    w.title.as_str()
                } else if !mission.goal.trim().is_empty() {
                    mission.goal.trim()
                } else {
                    mission.title.as_str()
                }
            )];
            for m in history[recent_start..]
                .iter()
                .filter(|m| {
                    matches!(
                        m.relation,
                        ChatRelation::HumanDirect | ChatRelation::AgentReply
                    )
                })
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                bullets.push(format!(
                    "- {}: {}",
                    m.sender_name,
                    truncate_preview(m.body.trim(), 140)
                ));
            }
            let summary = bullets.join("\n");
            let est_ctx = u64::try_from(summary.len() / 4).unwrap_or(320).max(240);
            self.clear_run_state(&mission.id, wid);
            let msg = self.store.reset_node_context_and_checkpoint(
                ws,
                &mission.id,
                wid,
                "Context compacted",
                &summary,
                est_ctx,
                "context.compacted",
            )?;
            self.publish_latest_events(principal, 0);
            return Ok(msg);
        }

        self.preflight_live_chat(ws, provider)?;
        // why: two processes on one provider session corrupt it, so compaction takes its turn like any message
        let turn_lock = self.agent_turn_lock(&mission.id, wid);
        let Ok(_turn_guard) = tokio::time::timeout(Duration::from_secs(2), turn_lock.lock()).await
        else {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                "Cannot compact while a turn is running.",
                "Wait for the turn to finish, or stop it first.",
            ));
        };
        let shared_dir = self.store.shared_workspace_dir(&mission.id);
        let _ = std::fs::create_dir_all(&shared_dir);
        let compact_instruction = "Compact our conversation so far into a concise handoff summary (under 250 words) for a brand-new session. Cover: (1) current goal, (2) key decisions and facts established, (3) shared workspace files and active crewmates, (4) open tasks or constraints. Output ONLY clean bullet points with no preamble.";
        let fresh_prompt =
            self.build_fresh_session_handoff(principal, &mission.id, wid, compact_instruction);
        let fresh_cmd = build_start_command_with_system(
            provider,
            model,
            ReasoningEffort::Low,
            None,
            &fresh_prompt,
        );
        let (cmd_spec, fallback_args) = match session_id {
            Some(sid) => (
                build_resume_command_with_system(
                    provider,
                    model,
                    ReasoningEffort::Low,
                    sid,
                    None,
                    compact_instruction,
                ),
                Some(fresh_cmd.args),
            ),
            None => (fresh_cmd, None),
        };
        let system_principal = Principal::operator(ws.clone(), "system:supervisor");
        let (_, token) = if let Some(w) = worker {
            self.store.mint_token(
                &system_principal,
                &format!("compact-{}", w.id.as_str()),
                ActorType::Worker,
                &format!("worker:{}", w.id.as_str()),
                Some(&mission.id),
                Some(&w.id),
                Scope::worker_scopes(),
                Some(600),
            )?
        } else {
            self.store.mint_token(
                &system_principal,
                &format!("compact-{}", mission.id.as_str()),
                ActorType::Captain,
                &format!("captain:{}", mission.id.as_str()),
                Some(&mission.id),
                None,
                Scope::captain_scopes(),
                Some(600),
            )?
        };
        let account_exec =
            crate::live_probe::resolve_account_execution(&self.store, ws, provider, account_id);
        let resolved = account_exec
            .binary
            .unwrap_or_else(|| PathBuf::from(cmd_spec.program));
        let account_envs = account_exec.envs;
        let base_envs = build_agent_base_envs(
            &token,
            &self.daemon_url,
            mission.id.as_str(),
            worker.map(|w| w.id.as_str()),
            &shared_dir,
            &self.store.skills_dir(),
            None,
            None,
        );
        let compact_started = self.store.now();
        let mut state_target = RunStateTarget {
            sup: self,
            workspace_id: ws,
            mission_id: &mission.id,
            worker_id: wid,
            provider,
            model,
            session_active: session_id.is_some(),
            started_at: compact_started,
            pid_atom: Arc::new(AtomicU32::new(0)),
            last_activity_at: Arc::new(AtomicI64::new(compact_started.unix_secs())),
        };
        state_target.set("thinking", "Compacting context...");
        let first = run_harness_once(
            &resolved,
            &cmd_spec.args,
            &shared_dir,
            provider,
            &base_envs,
            &account_envs,
            None,
            &mut state_target,
        )
        .await
        .map_err(|err| {
            let msg = format!(
                "Could not compact with {} (`{}`): {err}",
                provider.display_name(),
                cmd_spec.program
            );
            state_target.set("error", truncate_preview(&msg, 72));
            CaptainError::new(
                ErrorCode::ProviderUnavailable,
                msg,
                "Check provider CLI availability or use Clear context instead.",
            )
        })?;
        let mut outcome = first;
        if let Some(fresh_args) = fallback_args
            && should_retry_without_session(&outcome)
        {
            state_target.session_active = false;
            state_target.set("retrying", "Compacting from thread history...");
            if let Ok(retried) = run_harness_once(
                &resolved,
                &fresh_args,
                &shared_dir,
                provider,
                &base_envs,
                &account_envs,
                None,
                &mut state_target,
            )
            .await
            {
                outcome = retried;
            }
        }
        let summary_text = resolve_harness_reply(
            provider,
            cmd_spec.program,
            &outcome.final_reply,
            &outcome.failure_reason,
            &outcome.delta_buf,
            &outcome.plain_lines,
            &outcome.stderr_raw,
            &outcome.raw_error_json,
            outcome.exit_code,
            state_target.session_active,
        );
        if !outcome.succeeded_cleanly() || summary_text.trim().is_empty() {
            state_target.set(
                "error",
                truncate_preview(summary_text.lines().next().unwrap_or("Compact failed"), 72),
            );
            return Err(CaptainError::new(
                ErrorCode::Internal,
                format!("Context compaction failed: {summary_text}"),
                "Retry compaction or use Clear context for a clean slate.",
            ));
        }
        let est_ctx = u64::try_from(summary_text.len() / 4)
            .unwrap_or(500)
            .max(250);
        let msg = self.store.reset_node_context_and_checkpoint(
            ws,
            &mission.id,
            wid,
            "Context compacted",
            summary_text.trim(),
            est_ctx,
            "context.compacted",
        )?;
        self.set_run_state(
            ws,
            &mission.id,
            wid,
            AgentRunStatus::idle(provider, model, false, SystemClock.now()),
        );
        self.publish_latest_events(principal, 0);
        Ok(msg)
    }

    fn build_fresh_session_handoff(
        &self,
        principal: &Principal,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        current_prompt: &str,
    ) -> String {
        let Ok(mut history) = self
            .store
            .list_chat_messages(principal, mission_id, worker_id)
        else {
            return current_prompt.to_string();
        };
        if history.last().is_some_and(|m| {
            m.relation == ChatRelation::HumanDirect
                && (m.body.trim() == current_prompt.trim()
                    || format_chat_prompt_with_attachments(&m.body, &m.attachments).trim()
                        == current_prompt.trim())
        }) {
            history.pop();
        }
        let mut compacted_summary: Option<String> = None;
        if let Some(cp_idx) = history
            .iter()
            .rposition(|m| m.relation == ChatRelation::ContextCheckpoint)
        {
            let checkpoint = &history[cp_idx];
            if checkpoint.sender_name != "Context cleared" && !checkpoint.body.trim().is_empty() {
                compacted_summary = Some(truncate_preview(checkpoint.body.trim(), 4_000));
            }
            history = history.split_off(cp_idx + 1);
        }
        if compacted_summary.is_none()
            && history.len() == 1
            && history[0].relation == ChatRelation::AgentReply
            && history[0].body.starts_with("Hi, I am ")
        {
            return current_prompt.to_string();
        }
        const MAX_MESSAGES: usize = 20;
        const MAX_BYTES: usize = 12_000;
        let mut selected: Vec<String> = Vec::new();
        let mut used_bytes = 0usize;
        for msg in history.iter().rev().take(MAX_MESSAGES) {
            if msg.relation == ChatRelation::ContextCheckpoint {
                continue;
            }
            let with_atts = format_chat_prompt_with_attachments(&msg.body, &msg.attachments);
            let clean_body = truncate_preview(with_atts.trim(), 1_200);
            if clean_body.is_empty() {
                continue;
            }
            let role_tag = match msg.relation {
                ChatRelation::HumanDirect => "Human",
                ChatRelation::AgentReply => msg.sender_name.as_str(),
                ChatRelation::ParentChild => "Neighbor",
                ChatRelation::Sibling => "Sibling",
                ChatRelation::PeerCaptain => "PeerCaptain",
                ChatRelation::ExternalDirect => "External",
                ChatRelation::ContextCheckpoint => "System",
                ChatRelation::AdminInterject => "Admin",
            };
            let line = if role_tag == msg.sender_name || role_tag == "Human" {
                format!("[{role_tag}]: {clean_body}")
            } else {
                format!("[{role_tag} {}]: {clean_body}", msg.sender_name)
            };
            if used_bytes + line.len() + 1 > MAX_BYTES && !selected.is_empty() {
                break;
            }
            used_bytes += line.len() + 1;
            selected.push(line);
        }
        if compacted_summary.is_none() && selected.is_empty() {
            return current_prompt.to_string();
        }
        selected.reverse();
        let mut sections = Vec::new();
        if let Some(summary) = compacted_summary {
            sections.push(format!(
                "<compacted_context>\n{summary}\n</compacted_context>"
            ));
        }
        if !selected.is_empty() {
            sections.push(format!(
                "<conversation_history>\n{}\n</conversation_history>",
                selected.join("\n")
            ));
        }
        sections.push(format!(
            "<current_message>\n{current_prompt}\n</current_message>"
        ));
        sections.join("\n\n")
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_captain_turn(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        kind: QueuedTurnKind,
        sender: String,
        body: String,
        reply_dest: WorkerReplyDestination,
        dedupe_key: Option<String>,
        report_kind: Option<CrewReportKind>,
    ) {
        self.enqueue_captain_turn_at(
            workspace_id,
            mission_id,
            kind,
            sender,
            body,
            reply_dest,
            dedupe_key,
            report_kind,
            SystemClock.now(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_captain_turn_at(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        kind: QueuedTurnKind,
        sender: String,
        body: String,
        reply_dest: WorkerReplyDestination,
        dedupe_key: Option<String>,
        report_kind: Option<CrewReportKind>,
        queued_at: Timestamp,
    ) {
        let item = QueuedInboxItem {
            id: self.next_inbox_item_id(),
            kind,
            sender,
            body,
            reply_dest,
            queued_at,
            dedupe_key,
            report_kind,
        };
        let should_spawn = self.upsert_inbox_item(&workspace_id, &mission_id, None, item);
        if should_spawn {
            let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
            let cap_key = run_state_key(&mission_id, None);
            let already_busy = self
                .run_states
                .lock()
                .get(&cap_key)
                .is_some_and(AgentRunStatus::is_busy);
            if !already_busy && let Ok(mission) = self.store.get_mission(&sys, &mission_id) {
                let now = SystemClock.now();
                self.set_run_state(
                    &workspace_id,
                    &mission_id,
                    None,
                    AgentRunStatus {
                        phase: "starting".to_string(),
                        detail: format!("Starting {}...", mission.captain_provider.display_name()),
                        provider: mission.captain_provider,
                        model: mission.captain_model.clone(),
                        session_active: mission.captain_session_id.is_some(),
                        updated_at: now,
                        started_at: Some(now),
                        pid: None,
                        last_activity_at: Some(now),
                        queued_turns: 0,
                        queued_human_turns: 0,
                        queued_auto_turns: 0,
                        queued_items: Vec::new(),
                        waiting_on_background: false,
                        last_output_preview: None,
                        pid_alive: None,
                        cache_ttl_secs: None,
                        cache_touched_at: None,
                        last_turn_cache_read_tokens: 0,
                        last_turn_cache_write_tokens: 0,
                        last_turn_input_tokens: 0,
                        sandbox: None,
                    },
                );
            }
            self.spawn_captain_inbox_drainer(workspace_id, mission_id);
        }
    }

    fn spawn_captain_inbox_drainer(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
    ) {
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let cap_key = run_state_key(&mission_id, None);
            let mut drainer_guard = InboxDrainerGuard {
                inboxes: Arc::clone(&sup.agent_inboxes),
                key: cap_key.clone(),
                released: false,
            };
            let turn_lock = sup.agent_turn_lock(&mission_id, None);
            let _turn_guard = turn_lock.lock().await;
            loop {
                let remaining_active = off_the_async_path(|| {
                    sup.store
                        .active_direct_workers(&workspace_id, &mission_id)
                        .unwrap_or_default()
                });
                let Some(batch) =
                    sup.pop_coalesced_batch(&workspace_id, &mission_id, None, remaining_active)
                else {
                    drainer_guard.release();
                    break;
                };
                sup.run_single_captain_batch(&workspace_id, &mission_id, batch)
                    .await;
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn run_single_captain_batch(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        batch: CoalescedBatch,
    ) {
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let Ok(mission) = self.store.get_mission(&sys, mission_id) else {
            return;
        };
        if mission.status != helmroom_core::types::MissionStatus::Active {
            self.clear_run_state(mission_id, None);
            return;
        }
        if let Err(err) = self.preflight_live_chat(workspace_id, mission.captain_provider) {
            self.report_undeliverable_batch(workspace_id, mission_id, None, &mission, &err);
            return;
        }
        let shared_dir = self.store.shared_workspace_dir(mission_id);
        let _ = std::fs::create_dir_all(&shared_dir);
        let project_name = mission.project_id.as_ref().and_then(|pid| {
            self.store
                .list_projects(&sys)
                .ok()
                .and_then(|list| list.into_iter().find(|p| &p.id == pid).map(|p| p.name))
        });
        let (skills_section, skills_fp) = self.resolve_skills_prompt_for_node(&mission, None);
        let mut sys_prompt = self.build_prompt_with_defaults(
            &mission,
            None,
            None,
            project_name.as_deref(),
            &skills_section,
        );
        self.append_context_pins_to_prompt(&mission, None, &mut sys_prompt);
        let fresh_prompt = self.build_fresh_session_handoff(&sys, mission_id, None, &batch.prompt);
        let fresh_cmd = build_start_command_with_system(
            mission.captain_provider,
            &mission.captain_model,
            mission.captain_reasoning,
            Some(&sys_prompt),
            &fresh_prompt,
        );
        let had_session = mission.captain_session_id.is_some();
        let needs_briefing = mission.briefing_version < CURRENT_BRIEFING_VERSION;
        let resume_sys = self.resolve_resume_system_prompt(
            mission.captain_provider,
            &mission.id,
            None,
            had_session,
            needs_briefing,
            &sys_prompt,
            &skills_section,
            &skills_fp,
        );
        let (cmd_spec, fallback_start_args) = match &mission.captain_session_id {
            Some(sid) => (
                build_resume_command_with_system(
                    mission.captain_provider,
                    &mission.captain_model,
                    mission.captain_reasoning,
                    sid,
                    resume_sys.as_deref(),
                    &batch.prompt,
                ),
                Some(fresh_cmd.args),
            ),
            None => (fresh_cmd, None),
        };
        let Ok((_, captain_token)) = self.store.mint_token(
            &sys,
            &format!("captain-{}", mission_id.as_str()),
            ActorType::Captain,
            &format!("captain:{}", mission_id.as_str()),
            Some(mission_id),
            None,
            Scope::captain_scopes(),
            Some(4 * 3600),
        ) else {
            return;
        };
        let account_exec = crate::live_probe::resolve_account_execution(
            &self.store,
            workspace_id,
            mission.captain_provider,
            mission.account_id.as_ref(),
        );
        let provider = mission.captain_provider;
        let model = mission.captain_model.clone();
        let captain_name = mission.captain_name.clone();
        let program = cmd_spec.program;
        let args = cmd_spec.args;
        let cli_label = if account_exec.cli_command.trim().is_empty() {
            program.to_string()
        } else {
            account_exec.cli_command.clone()
        };
        let reply_dest_json = encode_run_reply_dest(&batch.reply_dest, batch.allow_silent);
        let run_id = self
            .store
            .create_agent_run(&NewAgentRun {
                workspace_id: workspace_id.clone(),
                mission_id: mission_id.clone(),
                worker_id: None,
                actor_name: captain_name.clone(),
                provider,
                model: model.clone(),
                program: cli_label.clone(),
                workdir: shared_dir.display().to_string(),
                reply_dest_json,
                had_session,
                steer_message: Some(batch.prompt),
            })
            .map(|r| r.id)
            .unwrap_or_else(|_| format!("run-ephem-{}", mission_id.as_str()));

        // why: a stop pressed after the message left the queue found no run to cancel, so honor it here
        if self.stop_epoch(&run_state_key(mission_id, None)) != batch.stop_epoch {
            let _ = self.store.finish_agent_run(&run_id, "cancelled");
            self.clear_run_state(mission_id, None);
            return;
        }

        let run_started = SystemClock.now();
        self.set_run_state(
            workspace_id,
            mission_id,
            None,
            AgentRunStatus {
                phase: "starting".to_string(),
                detail: format!("Starting {}...", provider.display_name()),
                provider,
                model: model.clone(),
                session_active: had_session,
                updated_at: run_started,
                started_at: Some(run_started),
                pid: None,
                last_activity_at: Some(run_started),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: None,
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            },
        );
        let cap_pid = Arc::new(AtomicU32::new(0));
        let cap_activity = Arc::new(AtomicI64::new(run_started.unix_secs()));
        let resolved = account_exec
            .binary
            .unwrap_or_else(|| PathBuf::from(&cli_label));
        let account_envs = account_exec.envs;
        let base_envs = build_agent_base_envs(
            &captain_token,
            &self.daemon_url,
            mission_id.as_str(),
            None,
            &shared_dir,
            &self.store.skills_dir(),
            Some(&cli_label),
            account_exec.account_id.as_ref().map(|a| a.as_str()),
        );
        let mut state_target = RunStateTarget {
            sup: self,
            workspace_id,
            mission_id,
            worker_id: None,
            provider,
            model: &model,
            session_active: had_session,
            started_at: run_started,
            pid_atom: Arc::clone(&cap_pid),
            last_activity_at: Arc::clone(&cap_activity),
        };
        let runs_dir = self.store.runs_dir();
        let pre_files = snapshot_shared_dir(&shared_dir);
        let handle = match launch_harness(
            &state_target,
            &runs_dir,
            &run_id,
            0,
            provider,
            &resolved,
            &args,
            &shared_dir,
            &base_envs,
            &account_envs,
        ) {
            Ok(h) => h,
            Err(err) => {
                let _ = self.store.finish_agent_run(&run_id, "failed");
                let msg = format!(
                    "Could not start {} (`{program}`): {err}",
                    provider.display_name()
                );
                self.set_run_state(
                    workspace_id,
                    mission_id,
                    None,
                    AgentRunStatus {
                        phase: "error".to_string(),
                        detail: truncate_preview(&msg, 72),
                        provider,
                        model: model.clone(),
                        session_active: had_session,
                        updated_at: SystemClock.now(),
                        started_at: None,
                        pid: None,
                        last_activity_at: None,
                        queued_turns: 0,
                        queued_human_turns: 0,
                        queued_auto_turns: 0,
                        queued_items: Vec::new(),
                        waiting_on_background: false,
                        last_output_preview: None,
                        pid_alive: None,
                        cache_ttl_secs: None,
                        cache_touched_at: None,
                        last_turn_cache_read_tokens: 0,
                        last_turn_cache_write_tokens: 0,
                        last_turn_input_tokens: 0,
                        sandbox: None,
                    },
                );
                let _ = self.store.append_chat_reply(
                    workspace_id,
                    mission_id,
                    None,
                    &captain_name,
                    "captain",
                    &msg,
                );
                self.publish_latest_events(&sys, 0);
                return;
            }
        };
        self.captain_pids
            .lock()
            .insert(mission_id.clone(), handle.pid);
        self.track_run_process(&run_id, &handle).await;
        let first_tail = tail_detached_harness(
            &run_id,
            handle.child,
            handle.pid,
            &handle.stdout_path,
            &handle.stderr_path,
            &handle.exit_path,
            &shared_dir,
            provider,
            Some(pre_files),
            None,
            &mut state_target,
        )
        .await;
        self.captain_pids.lock().remove(mission_id);
        cleanup_run_files(&handle.stdout_path, &handle.stderr_path, &handle.exit_path);
        if self.store.is_agent_run_cancelled(&run_id) {
            return;
        }
        let mut outcome = match first_tail {
            DetachedTailOutcome::Exited(out) => *out,
            DetachedTailOutcome::ProcessLost => {
                let _ = self.store.finish_agent_run(&run_id, "interrupted");
                self.set_run_state(
                    workspace_id,
                    mission_id,
                    None,
                    AgentRunStatus::idle(provider, &model, had_session, SystemClock.now()),
                );
                self.publish_latest_events(&sys, 0);
                return;
            }
        };

        let mut active_session = had_session;
        if provider == ProviderPlan::Codex
            && active_session
            && is_codex_thread_lock_conflict(&outcome)
        {
            // why: wait briefly and retry the exact resume command if a dying previous Codex process had not yet flushed its thread-store writer lock
            state_target.set("retrying", "Waiting for Codex thread lock...");
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            if self.store.is_agent_run_cancelled(&run_id) {
                return;
            }
            let lock_retry_pre = snapshot_shared_dir(&shared_dir);
            if let Ok(lock_retry_handle) = launch_harness(
                &state_target,
                &runs_dir,
                &run_id,
                2,
                provider,
                &resolved,
                &args,
                &shared_dir,
                &base_envs,
                &account_envs,
            ) {
                self.captain_pids
                    .lock()
                    .insert(mission_id.clone(), lock_retry_handle.pid);
                self.track_run_process(&run_id, &lock_retry_handle).await;
                let lock_retry_tail = tail_detached_harness(
                    &run_id,
                    lock_retry_handle.child,
                    lock_retry_handle.pid,
                    &lock_retry_handle.stdout_path,
                    &lock_retry_handle.stderr_path,
                    &lock_retry_handle.exit_path,
                    &shared_dir,
                    provider,
                    Some(lock_retry_pre),
                    None,
                    &mut state_target,
                )
                .await;
                self.captain_pids.lock().remove(mission_id);
                cleanup_run_files(
                    &lock_retry_handle.stdout_path,
                    &lock_retry_handle.stderr_path,
                    &lock_retry_handle.exit_path,
                );
                if let DetachedTailOutcome::Exited(retried) = lock_retry_tail {
                    outcome = *retried;
                }
            }
        }
        if self.store.is_agent_run_cancelled(&run_id) {
            return;
        }
        if let Some(fresh_args) = fallback_start_args
            && should_retry_without_session(&outcome)
        {
            let _ = self.store.clear_captain_session(workspace_id, mission_id);
            active_session = false;
            state_target.session_active = false;
            state_target.set("retrying", "Resetting stale session...");
            let retry_pre = snapshot_shared_dir(&shared_dir);
            if let Ok(retry_handle) = launch_harness(
                &state_target,
                &runs_dir,
                &run_id,
                1,
                provider,
                &resolved,
                &fresh_args,
                &shared_dir,
                &base_envs,
                &account_envs,
            ) {
                self.captain_pids
                    .lock()
                    .insert(mission_id.clone(), retry_handle.pid);
                self.track_run_process(&run_id, &retry_handle).await;
                let retry_tail = tail_detached_harness(
                    &run_id,
                    retry_handle.child,
                    retry_handle.pid,
                    &retry_handle.stdout_path,
                    &retry_handle.stderr_path,
                    &retry_handle.exit_path,
                    &shared_dir,
                    provider,
                    Some(retry_pre),
                    None,
                    &mut state_target,
                )
                .await;
                self.captain_pids.lock().remove(mission_id);
                cleanup_run_files(
                    &retry_handle.stdout_path,
                    &retry_handle.stderr_path,
                    &retry_handle.exit_path,
                );
                if let DetachedTailOutcome::Exited(retried) = retry_tail {
                    outcome = *retried;
                }
            }
        }

        self.finalize_captain_turn(
            workspace_id.clone(),
            mission_id,
            &captain_name,
            provider,
            model,
            program,
            active_session,
            &batch.reply_dest,
            batch.allow_silent,
            &outcome,
            &run_id,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue_worker_turn(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        worker_id: WorkerId,
        kind: QueuedTurnKind,
        sender: String,
        body: String,
        reply_dest: WorkerReplyDestination,
    ) {
        let item = QueuedInboxItem {
            id: self.next_inbox_item_id(),
            kind,
            sender,
            body,
            reply_dest,
            queued_at: SystemClock.now(),
            dedupe_key: None,
            report_kind: None,
        };
        let should_spawn =
            self.upsert_inbox_item(&workspace_id, &mission_id, Some(&worker_id), item);
        if should_spawn {
            let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
            let w_key = run_state_key(&mission_id, Some(&worker_id));
            let already_busy = self
                .run_states
                .lock()
                .get(&w_key)
                .is_some_and(AgentRunStatus::is_busy);
            if !already_busy && let Ok(worker) = self.store.get_worker(&sys, &worker_id) {
                let now = SystemClock.now();
                self.set_run_state(
                    &workspace_id,
                    &mission_id,
                    Some(&worker_id),
                    AgentRunStatus {
                        phase: "queued".to_string(),
                        detail: "Queued...".to_string(),
                        provider: worker.provider,
                        model: worker.model.clone(),
                        session_active: worker.session_id.is_some(),
                        updated_at: now,
                        started_at: Some(now),
                        pid: None,
                        last_activity_at: Some(now),
                        queued_turns: 0,
                        queued_human_turns: 0,
                        queued_auto_turns: 0,
                        queued_items: Vec::new(),
                        waiting_on_background: false,
                        last_output_preview: None,
                        pid_alive: None,
                        cache_ttl_secs: None,
                        cache_touched_at: None,
                        last_turn_cache_read_tokens: 0,
                        last_turn_cache_write_tokens: 0,
                        last_turn_input_tokens: 0,
                        sandbox: None,
                    },
                );
            }
            self.spawn_worker_inbox_drainer(workspace_id, mission_id, worker_id);
        }
    }

    fn spawn_worker_inbox_drainer(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        worker_id: WorkerId,
    ) {
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let w_key = run_state_key(&mission_id, Some(&worker_id));
            let mut drainer_guard = InboxDrainerGuard {
                inboxes: Arc::clone(&sup.agent_inboxes),
                key: w_key,
                released: false,
            };
            let turn_lock = sup.agent_turn_lock(&mission_id, Some(&worker_id));
            let _turn_guard = turn_lock.lock().await;
            loop {
                let Some(batch) =
                    sup.pop_coalesced_batch(&workspace_id, &mission_id, Some(&worker_id), 0)
                else {
                    drainer_guard.release();
                    break;
                };
                sup.run_single_worker_batch(&workspace_id, &mission_id, &worker_id, batch)
                    .await;
            }
        });
    }

    #[allow(clippy::too_many_lines)]
    async fn run_single_worker_batch(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: &WorkerId,
        batch: CoalescedBatch,
    ) {
        let agent_key = run_state_key(mission_id, Some(worker_id));
        self.clear_worker_explicit_reported(worker_id);
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let Ok(worker) = self.store.get_worker(&sys, worker_id) else {
            return;
        };
        if worker.state.is_terminal() {
            self.clear_run_state(mission_id, Some(worker_id));
            return;
        }
        if let Err(err) = self.preflight_live_chat(workspace_id, worker.provider) {
            if let Ok(mission) = self.store.get_mission(&sys, mission_id) {
                self.report_undeliverable_batch(
                    workspace_id,
                    mission_id,
                    Some(&worker),
                    &mission,
                    &err,
                );
            }
            if worker.state == WorkerState::Running {
                let _ = self.store.transition_worker(
                    &sys,
                    worker_id,
                    WorkerTransition::FinishWork,
                    Some("Message not delivered"),
                );
            }
            return;
        }
        if matches!(
            worker.state,
            WorkerState::NeedsHuman | WorkerState::ReadyForReview
        ) {
            let _ = self.store.transition_worker(
                &sys,
                worker_id,
                WorkerTransition::Steer,
                Some("resumed for queued messages"),
            );
        }

        let enqueued_at = SystemClock.now();
        let pid_atom = Arc::new(AtomicU32::new(0));
        let activity_atom = Arc::new(AtomicI64::new(enqueued_at.unix_secs()));
        self.active_worker_tasks.lock().insert(
            worker_id.clone(),
            ActiveWorkerTask {
                workspace_id: workspace_id.clone(),
                last_activity_at: Arc::clone(&activity_atom),
                pid: Arc::clone(&pid_atom),
            },
        );
        let _task_guard = ActiveTaskGuard {
            tasks: Arc::clone(&self.active_worker_tasks),
            worker_id: worker_id.clone(),
            pid_atom: Arc::clone(&pid_atom),
        };

        let Some(_slot_guard) = self
            .acquire_worker_slot(
                workspace_id,
                mission_id,
                worker_id,
                worker.provider,
                &worker.model,
                worker.session_id.is_some(),
                &|| self.stop_epoch(&agent_key) != batch.stop_epoch,
            )
            .await
        else {
            self.clear_run_state(mission_id, Some(worker_id));
            return;
        };

        let Ok(worker) = self.store.get_worker(&sys, worker_id) else {
            self.clear_run_state(mission_id, Some(worker_id));
            return;
        };
        if worker.state.is_terminal() {
            self.clear_run_state(mission_id, Some(worker_id));
            return;
        }

        let shared_dir = self.store.shared_workspace_dir(mission_id);
        let _ = std::fs::create_dir_all(&shared_dir);
        let (sys_prompt, skills_section, skills_fp) = match self.store.get_mission(&sys, mission_id)
        {
            Ok(mission) => {
                let parent_name = worker
                    .parent_worker_id
                    .as_ref()
                    .and_then(|pid| self.store.get_worker(&sys, pid).ok())
                    .map(|pw| pw.name);
                let (sec, fp) = self.resolve_skills_prompt_for_node(&mission, Some(&worker));
                let mut sp = self.build_prompt_with_defaults(
                    &mission,
                    Some(&worker),
                    parent_name.as_deref(),
                    None,
                    &sec,
                );
                self.append_context_pins_to_prompt(&mission, Some(&worker), &mut sp);
                (Some(sp), sec, fp)
            }
            Err(_) => (None, String::new(), String::new()),
        };
        let fresh_prompt =
            self.build_fresh_session_handoff(&sys, mission_id, Some(worker_id), &batch.prompt);
        let fresh_cmd = build_start_command_with_system(
            worker.provider,
            &worker.model,
            worker.reasoning_effort,
            sys_prompt.as_deref(),
            &fresh_prompt,
        );
        let had_session = worker.session_id.is_some();
        let needs_briefing = worker.briefing_version < CURRENT_BRIEFING_VERSION;
        let resume_sys = sys_prompt.as_deref().and_then(|sp| {
            self.resolve_resume_system_prompt(
                worker.provider,
                mission_id,
                Some(worker_id),
                had_session,
                needs_briefing,
                sp,
                &skills_section,
                &skills_fp,
            )
        });
        let (cmd_spec, fallback_start_args) = match &worker.session_id {
            Some(sid) => (
                build_resume_command_with_system(
                    worker.provider,
                    &worker.model,
                    worker.reasoning_effort,
                    sid,
                    resume_sys.as_deref(),
                    &batch.prompt,
                ),
                Some(fresh_cmd.args),
            ),
            None => (fresh_cmd, None),
        };
        let Ok((_, worker_token)) = self.store.mint_token(
            &sys,
            &format!("worker-steer-{}", worker_id.as_str()),
            ActorType::Worker,
            &format!("worker:{}", worker_id.as_str()),
            Some(mission_id),
            Some(worker_id),
            Scope::worker_scopes(),
            Some(4 * 3600),
        ) else {
            return;
        };
        let account_exec = crate::live_probe::resolve_account_execution(
            &self.store,
            workspace_id,
            worker.provider,
            worker.account_id.as_ref(),
        );
        let provider = worker.provider;
        let model = worker.model.clone();
        let worker_name = worker.name.clone();
        let program = cmd_spec.program;
        let args = cmd_spec.args;
        let cli_label = if account_exec.cli_command.trim().is_empty() {
            program.to_string()
        } else {
            account_exec.cli_command.clone()
        };
        let reply_dest_json =
            serde_json::to_string(&batch.reply_dest).unwrap_or_else(|_| "\"Human\"".to_string());
        let run_id = self
            .store
            .create_agent_run(&NewAgentRun {
                workspace_id: workspace_id.clone(),
                mission_id: mission_id.clone(),
                worker_id: Some(worker_id.clone()),
                actor_name: worker_name.clone(),
                provider,
                model: model.clone(),
                program: cli_label.clone(),
                workdir: shared_dir.display().to_string(),
                reply_dest_json,
                had_session,
                steer_message: Some(batch.prompt),
            })
            .map(|r| r.id)
            .unwrap_or_else(|_| format!("run-ephem-{}", worker_id.as_str()));

        // why: a stop pressed after the message left the queue found no run to cancel, so honor it here
        if self.stop_epoch(&agent_key) != batch.stop_epoch {
            let _ = self.store.finish_agent_run(&run_id, "cancelled");
            self.clear_run_state(mission_id, Some(worker_id));
            return;
        }

        let run_started = SystemClock.now();
        activity_atom.store(run_started.unix_secs(), Ordering::Release);
        self.set_run_state(
            workspace_id,
            mission_id,
            Some(worker_id),
            AgentRunStatus {
                phase: "starting".to_string(),
                detail: format!("Starting {}...", provider.display_name()),
                provider,
                model: model.clone(),
                session_active: had_session,
                updated_at: run_started,
                started_at: Some(run_started),
                pid: None,
                last_activity_at: Some(run_started),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: None,
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            },
        );
        let resolved = account_exec
            .binary
            .unwrap_or_else(|| PathBuf::from(&cli_label));
        let account_envs = account_exec.envs;
        let base_envs = build_agent_base_envs(
            &worker_token,
            &self.daemon_url,
            mission_id.as_str(),
            Some(worker_id.as_str()),
            &shared_dir,
            &self.store.skills_dir(),
            Some(&cli_label),
            account_exec.account_id.as_ref().map(|a| a.as_str()),
        );
        let mut state_target = RunStateTarget {
            sup: self,
            workspace_id,
            mission_id,
            worker_id: Some(worker_id),
            provider,
            model: &model,
            session_active: had_session,
            started_at: run_started,
            pid_atom: Arc::clone(&pid_atom),
            last_activity_at: Arc::clone(&activity_atom),
        };
        let runs_dir = self.store.runs_dir();
        let pre_files = snapshot_shared_dir(&shared_dir);
        let handle = match launch_harness(
            &state_target,
            &runs_dir,
            &run_id,
            0,
            provider,
            &resolved,
            &args,
            &shared_dir,
            &base_envs,
            &account_envs,
        ) {
            Ok(h) => h,
            Err(err) => {
                self.clear_worker_explicit_reported(worker_id);
                let _ = self.store.finish_agent_run(&run_id, "failed");
                let msg = format!(
                    "Could not start {} (`{program}`): {err}",
                    provider.display_name()
                );
                self.set_run_state(
                    workspace_id,
                    mission_id,
                    Some(worker_id),
                    AgentRunStatus {
                        phase: "error".to_string(),
                        detail: truncate_preview(&msg, 72),
                        provider,
                        model: model.clone(),
                        session_active: had_session,
                        updated_at: SystemClock.now(),
                        started_at: None,
                        pid: None,
                        last_activity_at: None,
                        queued_turns: 0,
                        queued_human_turns: 0,
                        queued_auto_turns: 0,
                        queued_items: Vec::new(),
                        waiting_on_background: false,
                        last_output_preview: None,
                        pid_alive: None,
                        cache_ttl_secs: None,
                        cache_touched_at: None,
                        last_turn_cache_read_tokens: 0,
                        last_turn_cache_write_tokens: 0,
                        last_turn_input_tokens: 0,
                        sandbox: None,
                    },
                );
                let _ = self.store.append_chat_reply(
                    workspace_id,
                    mission_id,
                    Some(worker_id),
                    &worker_name,
                    "worker",
                    &msg,
                );
                let _ = self.store.transition_worker(
                    &sys,
                    worker_id,
                    WorkerTransition::Fail,
                    Some(&msg),
                );
                self.report_worker_failure(workspace_id, mission_id, worker_id, &worker_name, &msg);
                self.publish_latest_events(&sys, 0);
                return;
            }
        };
        self.track_run_process(&run_id, &handle).await;
        let first_tail = tail_detached_harness(
            &run_id,
            handle.child,
            handle.pid,
            &handle.stdout_path,
            &handle.stderr_path,
            &handle.exit_path,
            &shared_dir,
            provider,
            Some(pre_files),
            Some((&self.running_pids, worker_id)),
            &mut state_target,
        )
        .await;
        cleanup_run_files(&handle.stdout_path, &handle.stderr_path, &handle.exit_path);
        if self.store.is_agent_run_cancelled(&run_id) {
            return;
        }
        let mut outcome = match first_tail {
            DetachedTailOutcome::Exited(out) => *out,
            DetachedTailOutcome::ProcessLost => {
                self.clear_worker_explicit_reported(worker_id);
                let _ = self.store.finish_agent_run(&run_id, "interrupted");
                let _ = self.store.transition_worker(
                    &sys,
                    worker_id,
                    WorkerTransition::FinishWork,
                    Some("Interrupted"),
                );
                self.set_run_state(
                    workspace_id,
                    mission_id,
                    Some(worker_id),
                    AgentRunStatus::idle(provider, &model, had_session, SystemClock.now()),
                );
                self.publish_latest_events(&sys, 0);
                return;
            }
        };

        let mut active_session = had_session;
        if provider == ProviderPlan::Codex
            && active_session
            && is_codex_thread_lock_conflict(&outcome)
        {
            state_target.set("retrying", "Waiting for Codex thread lock...");
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            if self.store.is_agent_run_cancelled(&run_id) {
                return;
            }
            let lock_retry_pre = snapshot_shared_dir(&shared_dir);
            if let Ok(lock_retry_handle) = launch_harness(
                &state_target,
                &runs_dir,
                &run_id,
                2,
                provider,
                &resolved,
                &args,
                &shared_dir,
                &base_envs,
                &account_envs,
            ) {
                self.track_run_process(&run_id, &lock_retry_handle).await;
                let lock_retry_tail = tail_detached_harness(
                    &run_id,
                    lock_retry_handle.child,
                    lock_retry_handle.pid,
                    &lock_retry_handle.stdout_path,
                    &lock_retry_handle.stderr_path,
                    &lock_retry_handle.exit_path,
                    &shared_dir,
                    provider,
                    Some(lock_retry_pre),
                    Some((&self.running_pids, worker_id)),
                    &mut state_target,
                )
                .await;
                cleanup_run_files(
                    &lock_retry_handle.stdout_path,
                    &lock_retry_handle.stderr_path,
                    &lock_retry_handle.exit_path,
                );
                if let DetachedTailOutcome::Exited(retried) = lock_retry_tail {
                    outcome = *retried;
                }
            }
        }
        if self.store.is_agent_run_cancelled(&run_id) {
            return;
        }
        if let Some(fresh_args) = fallback_start_args
            && should_retry_without_session(&outcome)
        {
            let _ = self.store.clear_worker_session(workspace_id, worker_id);
            active_session = false;
            state_target.session_active = false;
            state_target.set("retrying", "Resetting stale session...");
            let retry_pre = snapshot_shared_dir(&shared_dir);
            if let Ok(retry_handle) = launch_harness(
                &state_target,
                &runs_dir,
                &run_id,
                1,
                provider,
                &resolved,
                &fresh_args,
                &shared_dir,
                &base_envs,
                &account_envs,
            ) {
                self.track_run_process(&run_id, &retry_handle).await;
                let retry_tail = tail_detached_harness(
                    &run_id,
                    retry_handle.child,
                    retry_handle.pid,
                    &retry_handle.stdout_path,
                    &retry_handle.stderr_path,
                    &retry_handle.exit_path,
                    &shared_dir,
                    provider,
                    Some(retry_pre),
                    Some((&self.running_pids, worker_id)),
                    &mut state_target,
                )
                .await;
                cleanup_run_files(
                    &retry_handle.stdout_path,
                    &retry_handle.stderr_path,
                    &retry_handle.exit_path,
                );
                if let DetachedTailOutcome::Exited(retried) = retry_tail {
                    outcome = *retried;
                }
            }
        }

        self.finalize_worker_turn(
            workspace_id.clone(),
            mission_id.clone(),
            worker_id,
            worker_name,
            provider,
            model,
            program,
            active_session,
            &batch.reply_dest,
            &outcome,
            &run_id,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_cache_turn(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        provider: ProviderPlan,
        model: &str,
        turn: StreamUsageDelta,
        ttl_secs: Option<u32>,
    ) {
        if turn.input_tokens == 0 && turn.cache_read_tokens == 0 && turn.cache_write_tokens == 0 {
            return;
        }
        let _ = self.store.record_node_cache_turn(
            workspace_id,
            mission_id,
            worker_id,
            provider,
            model,
            PromptCacheTelemetry {
                ttl_secs,
                touched_at: None,
                read_tokens: turn.cache_read_tokens,
                write_tokens: turn.cache_write_tokens,
                input_tokens: turn.input_tokens,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_harness_outcome_usage(
        &self,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
        provider: ProviderPlan,
        model: &str,
        outcome: &HarnessRunOutcome,
    ) {
        if provider == ProviderPlan::Codex {
            let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
            let (stored_session, account_id, prev_usage) = if let Some(wid) = worker_id {
                self.store
                    .get_worker(&sys, wid)
                    .map(|w| (w.session_id, w.account_id, w.usage))
                    .unwrap_or_default()
            } else {
                self.store
                    .get_mission(&sys, mission_id)
                    .map(|m| (m.captain_session_id, m.account_id, m.usage))
                    .unwrap_or_default()
            };
            let active_sid = outcome
                .observed_session_id
                .as_deref()
                .or(stored_session.as_deref());
            let account_exec = crate::live_probe::resolve_account_execution(
                &self.store,
                workspace_id,
                provider,
                account_id.as_ref(),
            );
            let codex_home = account_exec
                .envs
                .iter()
                .find(|(k, _)| k == "CODEX_HOME")
                .map(|(_, v)| PathBuf::from(v));
            let rollout = active_sid.and_then(|sid| {
                crate::live_probe::read_codex_rollout_usage(codex_home.as_deref(), sid)
            });
            if let Some(r) = rollout {
                let total = if !r.total_usage.is_empty() {
                    r.total_usage
                } else {
                    outcome.effective_usage()
                };
                if !total.is_empty() || r.last_context_tokens > 0 {
                    let ctx = (r.last_context_tokens > 0).then_some(r.last_context_tokens);
                    let _ = self.store.record_node_usage_cumulative_snapshot(
                        workspace_id,
                        mission_id,
                        worker_id,
                        total.input_tokens,
                        total.output_tokens,
                        total.reasoning_tokens,
                        total.cache_read_tokens,
                        total.cache_write_tokens,
                        ctx,
                        !r.total_usage.is_empty(),
                    );
                    self.record_cache_turn(
                        workspace_id,
                        mission_id,
                        worker_id,
                        provider,
                        model,
                        cumulative_turn_delta(total, &prev_usage),
                        None,
                    );
                }
                return;
            }
            let total = outcome.effective_usage();
            if !total.is_empty() {
                let model_ctx = lookup_model(provider, model).context_window;
                let turn_delta = cumulative_turn_delta(total, &prev_usage);
                let delta_fp = turn_delta.context_footprint();
                let safe_ctx = if outcome.step_context_tokens > 0
                    && outcome.step_context_tokens <= model_ctx
                {
                    Some(outcome.step_context_tokens)
                } else if delta_fp > 0 && outcome.tool_calls_seen == 0 && delta_fp <= model_ctx {
                    Some(delta_fp)
                } else if delta_fp > 0 && outcome.tool_calls_seen > 0 {
                    let steps = u64::from(outcome.tool_calls_seen).saturating_add(1);
                    let est = delta_fp / steps;
                    (est > 0).then_some(est.min(model_ctx))
                } else {
                    None
                };
                let _ = self.store.record_node_usage_cumulative_snapshot(
                    workspace_id,
                    mission_id,
                    worker_id,
                    total.input_tokens,
                    total.output_tokens,
                    total.reasoning_tokens,
                    total.cache_read_tokens,
                    total.cache_write_tokens,
                    safe_ctx,
                    false,
                );
                self.record_cache_turn(
                    workspace_id,
                    mission_id,
                    worker_id,
                    provider,
                    model,
                    turn_delta,
                    None,
                );
            }
            return;
        }
        let total = outcome.effective_usage();
        if !total.is_empty() {
            let _ = self.store.record_node_usage(
                workspace_id,
                mission_id,
                worker_id,
                total.input_tokens,
                total.output_tokens,
                total.reasoning_tokens,
                total.cache_read_tokens,
                total.cache_write_tokens,
                outcome.effective_context_tokens(provider, model),
            );
            self.record_cache_turn(
                workspace_id,
                mission_id,
                worker_id,
                provider,
                model,
                total,
                outcome.cache_ttl_secs,
            );
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn finalize_captain_turn(
        &self,
        workspace_id: WorkspaceId,
        mission_id: &MissionId,
        captain_name: &str,
        provider: ProviderPlan,
        model: String,
        program: &str,
        mut active_session: bool,
        reply_dest: &WorkerReplyDestination,
        allow_silent: bool,
        outcome: &HarnessRunOutcome,
        run_id: &str,
    ) {
        if self.store.is_agent_run_cancelled(run_id) {
            return;
        }
        let had_resumed_session = active_session;
        let final_status = if outcome.succeeded_cleanly() {
            "completed"
        } else {
            "failed"
        };
        let _ = self.store.finish_agent_run(run_id, final_status);
        self.refresh_usage_after_turn(&workspace_id, provider);
        // why: the old session and its usage must not come back after the user cleared the context or moved the agent
        let replaced = self.turn_context_replaced(
            &workspace_id,
            mission_id,
            None,
            provider,
            active_session || outcome.session_persisted,
        );
        if replaced {
            active_session = false;
        } else if outcome.succeeded_cleanly() {
            if let Some(ref sid) = outcome.observed_session_id {
                let _ = self
                    .store
                    .set_captain_session(&workspace_id, mission_id, sid);
                active_session = true;
            }
            let _ = self.store.mark_mission_briefed(
                &workspace_id,
                mission_id,
                CURRENT_BRIEFING_VERSION,
            );
        } else if !active_session && outcome.observed_session_id.is_some() {
            // why: roll back provisionally persisted session_id when a brand-new turn fails so poisoned sessions are never retained
            let _ = self.store.clear_captain_session(&workspace_id, mission_id);
        }
        let reply_text = resolve_harness_reply(
            provider,
            program,
            &outcome.final_reply,
            &outcome.failure_reason,
            &outcome.delta_buf,
            &outcome.plain_lines,
            &outcome.stderr_raw,
            &outcome.raw_error_json,
            outcome.exit_code,
            had_resumed_session,
        );
        if !replaced {
            self.record_harness_outcome_usage(
                &workspace_id,
                mission_id,
                None,
                provider,
                &model,
                outcome,
            );
        }
        let (provider, model) = self
            .node_session(&workspace_id, mission_id, None)
            .filter(|_| replaced)
            .map_or((provider, model), |(p, m, _)| (p, m));
        let raw_reply_empty = outcome.succeeded_cleanly()
            && outcome.final_reply.trim().is_empty()
            && outcome.delta_buf.trim().is_empty()
            && outcome.plain_lines.is_empty();
        let reply_is_silent =
            outcome.succeeded_cleanly() && (raw_reply_empty || is_silent_turn_reply(&reply_text));
        let suppress_human_reply = allow_silent && reply_is_silent;
        match reply_dest {
            WorkerReplyDestination::Human => {
                if suppress_human_reply {
                    let _ = self.store.record_audit(
                        &workspace_id,
                        ActorType::Captain,
                        &format!("captain:{}", mission_id.as_str()),
                        "captain.turn_silent",
                        mission_id.as_str(),
                        &format!("{captain_name} completed internal wake silently"),
                    );
                } else {
                    let persisted_reply = if reply_is_silent {
                        "[SILENT]"
                    } else {
                        reply_text.as_str()
                    };
                    let _ = self.store.append_chat_reply(
                        &workspace_id,
                        mission_id,
                        None,
                        captain_name,
                        "captain",
                        persisted_reply,
                    );
                }
            }
            WorkerReplyDestination::Internal => {}
            WorkerReplyDestination::Agent {
                mission_id: dst_mid,
                worker_id: dst_wid,
                name: dst_name,
                relation,
            } => {
                let _ = self.store.append_captain_routed_reply(
                    &workspace_id,
                    mission_id,
                    captain_name,
                    dst_mid,
                    dst_wid.as_ref(),
                    dst_name,
                    *relation,
                    &reply_text,
                );
            }
        }
        if outcome.succeeded_cleanly() {
            self.set_run_state(
                &workspace_id,
                mission_id,
                None,
                AgentRunStatus::idle(provider, &model, active_session, SystemClock.now()),
            );
        } else {
            let err_line = reply_text.lines().next().unwrap_or("Execution failed");
            self.set_run_state(
                &workspace_id,
                mission_id,
                None,
                AgentRunStatus {
                    phase: "error".to_string(),
                    detail: truncate_preview(err_line, 72),
                    provider,
                    model,
                    session_active: active_session,
                    updated_at: SystemClock.now(),
                    started_at: None,
                    pid: None,
                    last_activity_at: None,
                    queued_turns: 0,
                    queued_human_turns: 0,
                    queued_auto_turns: 0,
                    queued_items: Vec::new(),
                    waiting_on_background: false,
                    last_output_preview: None,
                    pid_alive: None,
                    cache_ttl_secs: None,
                    cache_touched_at: None,
                    last_turn_cache_read_tokens: 0,
                    last_turn_cache_write_tokens: 0,
                    last_turn_input_tokens: 0,
                    sandbox: None,
                },
            );
        }
        let sys = Principal::operator(workspace_id, "system:supervisor");
        self.publish_latest_events(&sys, 0);
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn spawn_harness_task(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        worker_id: WorkerId,
        worker_name: String,
        provider: ProviderPlan,
        model: String,
        mut had_session: bool,
        steer_message: Option<String>,
        workdir: PathBuf,
        program: &'static str,
        mut args: Vec<String>,
        mut fallback_start_args: Option<Vec<String>>,
        worker_token: String,
        account_exec: crate::live_probe::ResolvedAccountExecution,
        reply_dest: WorkerReplyDestination,
    ) {
        let enqueued_at = SystemClock.now();
        let cli_label = if account_exec.cli_command.trim().is_empty() {
            program.to_string()
        } else {
            account_exec.cli_command.clone()
        };
        let pid_atom = Arc::new(AtomicU32::new(0));
        let activity_atom = Arc::new(AtomicI64::new(enqueued_at.unix_secs()));
        let reply_dest_json =
            serde_json::to_string(&reply_dest).unwrap_or_else(|_| "\"Human\"".to_string());
        let run_id = self
            .store
            .create_agent_run(&NewAgentRun {
                workspace_id: workspace_id.clone(),
                mission_id: mission_id.clone(),
                worker_id: Some(worker_id.clone()),
                actor_name: worker_name.clone(),
                provider,
                model: model.clone(),
                program: cli_label.clone(),
                workdir: workdir.display().to_string(),
                reply_dest_json,
                had_session,
                steer_message: steer_message.clone(),
            })
            .map(|r| r.id)
            .unwrap_or_else(|_| format!("run-ephem-{}", worker_id.as_str()));
        self.active_worker_tasks
            .lock()
            .entry(worker_id.clone())
            .or_insert_with(|| ActiveWorkerTask {
                workspace_id: workspace_id.clone(),
                last_activity_at: Arc::clone(&activity_atom),
                pid: Arc::clone(&pid_atom),
            });
        let w_key = run_state_key(&mission_id, Some(&worker_id));
        let already_busy = self
            .run_states
            .lock()
            .get(&w_key)
            .is_some_and(AgentRunStatus::is_busy);
        if !already_busy {
            self.set_run_state(
                &workspace_id,
                &mission_id,
                Some(&worker_id),
                AgentRunStatus {
                    phase: "queued".to_string(),
                    detail: "Queued...".to_string(),
                    provider,
                    model: model.clone(),
                    session_active: had_session,
                    updated_at: enqueued_at,
                    started_at: Some(enqueued_at),
                    pid: None,
                    last_activity_at: Some(enqueued_at),
                    queued_turns: 0,
                    queued_human_turns: 0,
                    queued_auto_turns: 0,
                    queued_items: Vec::new(),
                    waiting_on_background: false,
                    last_output_preview: None,
                    pid_alive: None,
                    cache_ttl_secs: None,
                    cache_touched_at: None,
                    last_turn_cache_read_tokens: 0,
                    last_turn_cache_write_tokens: 0,
                    last_turn_input_tokens: 0,
                    sandbox: None,
                },
            );
        }
        let turn_lock = self.agent_turn_lock(&mission_id, Some(&worker_id));
        let prelocked_turn_guard = Arc::clone(&turn_lock).try_lock_owned().ok();
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let _turn_guard = match prelocked_turn_guard {
                Some(guard) => guard,
                None => turn_lock.lock_owned().await,
            };
            sup.clear_worker_explicit_reported(&worker_id);
            sup.active_worker_tasks.lock().insert(
                worker_id.clone(),
                ActiveWorkerTask {
                    workspace_id: workspace_id.clone(),
                    last_activity_at: Arc::clone(&activity_atom),
                    pid: Arc::clone(&pid_atom),
                },
            );
            let _task_guard = ActiveTaskGuard {
                tasks: Arc::clone(&sup.active_worker_tasks),
                worker_id: worker_id.clone(),
                pid_atom: Arc::clone(&pid_atom),
            };
            if sup.store.is_agent_run_cancelled(&run_id) {
                return;
            }

            let Some(_slot_guard) = sup
                .acquire_worker_slot(
                    &workspace_id,
                    &mission_id,
                    &worker_id,
                    provider,
                    &model,
                    had_session,
                    &|| sup.store.is_agent_run_cancelled(&run_id),
                )
                .await
            else {
                let _ = sup.store.finish_agent_run(&run_id, "cancelled");
                sup.clear_run_state(&mission_id, Some(&worker_id));
                return;
            };
            if sup.store.is_agent_run_cancelled(&run_id) {
                sup.clear_run_state(&mission_id, Some(&worker_id));
                return;
            }

            let sys_check = Principal::operator(workspace_id.clone(), "system:supervisor");
            if let Ok(latest_worker) = sup.store.get_worker(&sys_check, &worker_id) {
                if latest_worker.state.is_terminal() {
                    let _ = sup.store.finish_agent_run(&run_id, "cancelled");
                    sup.clear_run_state(&mission_id, Some(&worker_id));
                    return;
                }
                if !had_session
                    && let Some(ref fresh_sid) = latest_worker.session_id
                    && let Some(ref msg_text) = steer_message
                {
                    let original_start_args = args.clone();
                    let resume_spec = build_resume_command_with_system(
                        provider,
                        &model,
                        latest_worker.reasoning_effort,
                        fresh_sid,
                        None,
                        msg_text,
                    );
                    args = resume_spec.args;
                    fallback_start_args = Some(original_start_args);
                    had_session = true;
                }
            } else {
                let _ = sup.store.finish_agent_run(&run_id, "cancelled");
                sup.clear_run_state(&mission_id, Some(&worker_id));
                return;
            }

            let run_started = SystemClock.now();
            activity_atom.store(run_started.unix_secs(), Ordering::Release);
            sup.set_run_state(
                &workspace_id,
                &mission_id,
                Some(&worker_id),
                AgentRunStatus {
                    phase: "starting".to_string(),
                    detail: format!("Starting {}...", provider.display_name()),
                    provider,
                    model: model.clone(),
                    session_active: had_session,
                    updated_at: run_started,
                    started_at: Some(run_started),
                    pid: None,
                    last_activity_at: Some(run_started),
                    queued_turns: 0,
                    queued_human_turns: 0,
                    queued_auto_turns: 0,
                    queued_items: Vec::new(),
                    waiting_on_background: false,
                    last_output_preview: None,
                    pid_alive: None,
                    cache_ttl_secs: None,
                    cache_touched_at: None,
                    last_turn_cache_read_tokens: 0,
                    last_turn_cache_write_tokens: 0,
                    last_turn_input_tokens: 0,
                    sandbox: None,
                },
            );

            let resolved = account_exec
                .binary
                .unwrap_or_else(|| PathBuf::from(&cli_label));
            let account_envs = account_exec.envs;
            let base_envs = build_agent_base_envs(
                &worker_token,
                &sup.daemon_url,
                mission_id.as_str(),
                Some(worker_id.as_str()),
                &workdir,
                &sup.store.skills_dir(),
                Some(&cli_label),
                account_exec.account_id.as_ref().map(|a| a.as_str()),
            );
            let mut state_target = RunStateTarget {
                sup: &sup,
                workspace_id: &workspace_id,
                mission_id: &mission_id,
                worker_id: Some(&worker_id),
                provider,
                model: &model,
                session_active: had_session,
                started_at: run_started,
                pid_atom: Arc::clone(&pid_atom),
                last_activity_at: Arc::clone(&activity_atom),
            };
            let runs_dir = sup.store.runs_dir();
            let pre_files = snapshot_shared_dir(&workdir);
            let handle = match launch_harness(
                &state_target,
                &runs_dir,
                &run_id,
                0,
                provider,
                &resolved,
                &args,
                &workdir,
                &base_envs,
                &account_envs,
            ) {
                Ok(h) => h,
                Err(err) => {
                    sup.clear_worker_explicit_reported(&worker_id);
                    let _ = sup.store.finish_agent_run(&run_id, "failed");
                    let msg = format!(
                        "Could not start {} (`{program}`): {err}",
                        provider.display_name()
                    );
                    sup.set_run_state(
                        &workspace_id,
                        &mission_id,
                        Some(&worker_id),
                        AgentRunStatus {
                            phase: "error".to_string(),
                            detail: truncate_preview(&msg, 72),
                            provider,
                            model: model.clone(),
                            session_active: had_session,
                            updated_at: SystemClock.now(),
                            started_at: None,
                            pid: None,
                            last_activity_at: None,
                            queued_turns: 0,
                            queued_human_turns: 0,
                            queued_auto_turns: 0,
                            queued_items: Vec::new(),
                            waiting_on_background: false,
                            last_output_preview: None,
                            pid_alive: None,
                            cache_ttl_secs: None,
                            cache_touched_at: None,
                            last_turn_cache_read_tokens: 0,
                            last_turn_cache_write_tokens: 0,
                            last_turn_input_tokens: 0,
                            sandbox: None,
                        },
                    );
                    let _ = sup.store.append_chat_reply(
                        &workspace_id,
                        &mission_id,
                        Some(&worker_id),
                        &worker_name,
                        "worker",
                        &msg,
                    );
                    let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
                    let _ = sup.store.transition_worker(
                        &sys,
                        &worker_id,
                        WorkerTransition::Fail,
                        Some(&msg),
                    );
                    sup.report_worker_failure(
                        &workspace_id,
                        &mission_id,
                        &worker_id,
                        &worker_name,
                        &msg,
                    );
                    sup.publish_latest_events(&sys, 0);
                    return;
                }
            };
            sup.track_run_process(&run_id, &handle).await;
            let first_tail = tail_detached_harness(
                &run_id,
                handle.child,
                handle.pid,
                &handle.stdout_path,
                &handle.stderr_path,
                &handle.exit_path,
                &workdir,
                provider,
                Some(pre_files),
                Some((&sup.running_pids, &worker_id)),
                &mut state_target,
            )
            .await;
            cleanup_run_files(&handle.stdout_path, &handle.stderr_path, &handle.exit_path);
            let mut outcome = match first_tail {
                DetachedTailOutcome::Exited(out) => *out,
                DetachedTailOutcome::ProcessLost => {
                    sup.clear_worker_explicit_reported(&worker_id);
                    if sup.store.is_agent_run_cancelled(&run_id) {
                        return;
                    }
                    let _ = sup.store.finish_agent_run(&run_id, "interrupted");
                    let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
                    let note = "Interrupted unexpectedly (process stopped) - message to resume";
                    if let Ok(w) = sup.store.get_worker(&sys, &worker_id)
                        && w.state == WorkerState::Running
                    {
                        let _ = sup.store.transition_worker(
                            &sys,
                            &worker_id,
                            WorkerTransition::FinishWork,
                            Some(note),
                        );
                    }
                    let _ = sup.store.update_worker_session_and_log(
                        &workspace_id,
                        &worker_id,
                        None,
                        Some(note),
                        Some(note),
                    );
                    sup.set_run_state(
                        &workspace_id,
                        &mission_id,
                        Some(&worker_id),
                        AgentRunStatus::idle(provider, &model, had_session, SystemClock.now()),
                    );
                    sup.publish_latest_events(&sys, 0);
                    return;
                }
            };

            let mut active_session = had_session;
            if provider == ProviderPlan::Codex
                && active_session
                && is_codex_thread_lock_conflict(&outcome)
            {
                state_target.set("retrying", "Waiting for Codex thread lock...");
                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                if sup.store.is_agent_run_cancelled(&run_id) {
                    return;
                }
                let lock_retry_pre = snapshot_shared_dir(&workdir);
                if let Ok(lock_retry_handle) = launch_harness(
                    &state_target,
                    &runs_dir,
                    &run_id,
                    2,
                    provider,
                    &resolved,
                    &args,
                    &workdir,
                    &base_envs,
                    &account_envs,
                ) {
                    sup.track_run_process(&run_id, &lock_retry_handle).await;
                    let lock_retry_tail = tail_detached_harness(
                        &run_id,
                        lock_retry_handle.child,
                        lock_retry_handle.pid,
                        &lock_retry_handle.stdout_path,
                        &lock_retry_handle.stderr_path,
                        &lock_retry_handle.exit_path,
                        &workdir,
                        provider,
                        Some(lock_retry_pre),
                        Some((&sup.running_pids, &worker_id)),
                        &mut state_target,
                    )
                    .await;
                    cleanup_run_files(
                        &lock_retry_handle.stdout_path,
                        &lock_retry_handle.stderr_path,
                        &lock_retry_handle.exit_path,
                    );
                    if let DetachedTailOutcome::Exited(retried) = lock_retry_tail {
                        outcome = *retried;
                    }
                }
            }
            if sup.store.is_agent_run_cancelled(&run_id) {
                return;
            }
            if let Some(fresh_args) = fallback_start_args
                && should_retry_without_session(&outcome)
            {
                let _ = sup.store.clear_worker_session(&workspace_id, &worker_id);
                active_session = false;
                state_target.session_active = false;
                state_target.set("retrying", "Resetting stale session...");
                let retry_pre = snapshot_shared_dir(&workdir);
                if let Ok(retry_handle) = launch_harness(
                    &state_target,
                    &runs_dir,
                    &run_id,
                    1,
                    provider,
                    &resolved,
                    &fresh_args,
                    &workdir,
                    &base_envs,
                    &account_envs,
                ) {
                    sup.track_run_process(&run_id, &retry_handle).await;
                    let retry_tail = tail_detached_harness(
                        &run_id,
                        retry_handle.child,
                        retry_handle.pid,
                        &retry_handle.stdout_path,
                        &retry_handle.stderr_path,
                        &retry_handle.exit_path,
                        &workdir,
                        provider,
                        Some(retry_pre),
                        Some((&sup.running_pids, &worker_id)),
                        &mut state_target,
                    )
                    .await;
                    cleanup_run_files(
                        &retry_handle.stdout_path,
                        &retry_handle.stderr_path,
                        &retry_handle.exit_path,
                    );
                    if let DetachedTailOutcome::Exited(retried) = retry_tail {
                        outcome = *retried;
                    }
                }
            }

            sup.finalize_worker_turn(
                workspace_id,
                mission_id,
                &worker_id,
                worker_name,
                provider,
                model,
                program,
                active_session,
                &reply_dest,
                &outcome,
                &run_id,
            );
        });
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn finalize_worker_turn(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        worker_id: &WorkerId,
        worker_name: String,
        provider: ProviderPlan,
        model: String,
        program: &str,
        mut active_session: bool,
        reply_dest: &WorkerReplyDestination,
        outcome: &HarnessRunOutcome,
        run_id: &str,
    ) {
        if self.store.is_agent_run_cancelled(run_id) {
            return;
        }
        let had_resumed_session = active_session;
        let final_status = if outcome.succeeded_cleanly() {
            "completed"
        } else {
            "failed"
        };
        let _ = self.store.finish_agent_run(run_id, final_status);
        self.refresh_usage_after_turn(&workspace_id, provider);
        let replaced = self.turn_context_replaced(
            &workspace_id,
            &mission_id,
            Some(worker_id),
            provider,
            active_session || outcome.session_persisted,
        );
        let reply_text = resolve_harness_reply(
            provider,
            program,
            &outcome.final_reply,
            &outcome.failure_reason,
            &outcome.delta_buf,
            &outcome.plain_lines,
            &outcome.stderr_raw,
            &outcome.raw_error_json,
            outcome.exit_code,
            had_resumed_session,
        );
        let session_to_save = if replaced {
            active_session = false;
            None
        } else if outcome.succeeded_cleanly() {
            if outcome.observed_session_id.is_some() {
                active_session = true;
            }
            outcome.observed_session_id.as_deref()
        } else {
            if !active_session && outcome.observed_session_id.is_some() {
                // why: roll back provisionally persisted session_id when a brand-new turn fails so poisoned sessions are never retained
                let _ = self.store.clear_worker_session(&workspace_id, worker_id);
            }
            None
        };
        let _ = self.store.update_worker_session_and_log(
            &workspace_id,
            worker_id,
            session_to_save,
            Some(&reply_text),
            Some(&reply_text),
        );
        if outcome.succeeded_cleanly() && !replaced {
            let _ =
                self.store
                    .mark_worker_briefed(&workspace_id, worker_id, CURRENT_BRIEFING_VERSION);
        }
        if !replaced {
            self.record_harness_outcome_usage(
                &workspace_id,
                &mission_id,
                Some(worker_id),
                provider,
                &model,
                outcome,
            );
        }
        let (provider, model) = self
            .node_session(&workspace_id, &mission_id, Some(worker_id))
            .filter(|_| replaced)
            .map_or((provider, model), |(p, m, _)| (p, m));
        match reply_dest {
            WorkerReplyDestination::Human => {
                let persisted_reply =
                    if outcome.succeeded_cleanly() && is_silent_turn_reply(&reply_text) {
                        "[SILENT]"
                    } else {
                        reply_text.as_str()
                    };
                let _ = self.store.append_chat_reply(
                    &workspace_id,
                    &mission_id,
                    Some(worker_id),
                    &worker_name,
                    "worker",
                    persisted_reply,
                );
            }
            WorkerReplyDestination::Internal => {}
            WorkerReplyDestination::Agent {
                mission_id: dst_mid,
                worker_id: dst_wid,
                name: dst_name,
                relation,
            } => {
                let _ = self.store.append_agent_routed_reply(
                    &workspace_id,
                    &mission_id,
                    worker_id,
                    &worker_name,
                    dst_mid,
                    dst_wid.as_ref(),
                    dst_name,
                    *relation,
                    &reply_text,
                );
            }
        }

        if outcome.succeeded_cleanly() {
            self.set_run_state(
                &workspace_id,
                &mission_id,
                Some(worker_id),
                AgentRunStatus::idle(provider, &model, active_session, SystemClock.now()),
            );
        } else {
            let err_line = reply_text.lines().next().unwrap_or("Execution failed");
            self.set_run_state(
                &workspace_id,
                &mission_id,
                Some(worker_id),
                AgentRunStatus {
                    phase: "error".to_string(),
                    detail: truncate_preview(err_line, 72),
                    provider,
                    model,
                    session_active: active_session,
                    updated_at: SystemClock.now(),
                    started_at: None,
                    pid: None,
                    last_activity_at: None,
                    queued_turns: 0,
                    queued_human_turns: 0,
                    queued_auto_turns: 0,
                    queued_items: Vec::new(),
                    waiting_on_background: false,
                    last_output_preview: None,
                    pid_alive: None,
                    cache_ttl_secs: None,
                    cache_touched_at: None,
                    last_turn_cache_read_tokens: 0,
                    last_turn_cache_write_tokens: 0,
                    last_turn_input_tokens: 0,
                    sandbox: None,
                },
            );
        }

        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let current = self.store.get_worker(&sys, worker_id);
        let mut parent_wid_on_fail: Option<Option<WorkerId>> = None;
        let mut completed_direct_child = false;
        if let Ok(w) = current {
            if !outcome.succeeded_cleanly() {
                parent_wid_on_fail = Some(w.parent_worker_id.clone());
            } else if w.parent_worker_id.is_none()
                && matches!(reply_dest, WorkerReplyDestination::Internal)
            {
                completed_direct_child = true;
            }
            if w.state == WorkerState::Running {
                let transition = if outcome.succeeded_cleanly() {
                    WorkerTransition::FinishWork
                } else {
                    WorkerTransition::Fail
                };
                let summary_note = truncate_preview(reply_text.trim(), 400);
                let _ = self.store.transition_worker(
                    &sys,
                    worker_id,
                    transition,
                    (!summary_note.is_empty()).then_some(summary_note.as_str()),
                );
            }
        }
        let already_reported = self.take_worker_explicit_reported(worker_id);
        if let Some(p_wid) = parent_wid_on_fail {
            let err_summary = reply_text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("Execution failed")
                .to_string();
            let _ = self.store.post_crewmate_failure_to_parent(
                &workspace_id,
                &mission_id,
                p_wid.as_ref(),
                worker_id,
                &worker_name,
                &err_summary,
            );
            if p_wid.is_none() {
                self.queue_captain_crew_report(
                    workspace_id,
                    mission_id,
                    worker_id.as_str().to_string(),
                    worker_name,
                    CrewReportKind::Failed,
                    err_summary,
                );
            }
        } else if completed_direct_child && !already_reported {
            let summary_excerpt = truncate_preview(reply_text.trim(), 600);
            self.queue_captain_crew_report(
                workspace_id,
                mission_id,
                worker_id.as_str().to_string(),
                worker_name,
                CrewReportKind::TurnCompleted,
                summary_excerpt,
            );
        }
        self.publish_latest_events(&sys, 0);
    }

    #[must_use]
    pub fn is_mission_or_worker_busy(
        &self,
        mission_id: &MissionId,
        worker_id: Option<&WorkerId>,
    ) -> bool {
        let key = run_state_key(mission_id, worker_id);
        let state_busy = self
            .run_states
            .lock()
            .get(&key)
            .is_some_and(AgentRunStatus::is_busy);
        if state_busy {
            return true;
        }
        self.agent_inboxes
            .lock()
            .get(&key)
            .is_some_and(|inbox| inbox.draining || !inbox.items.is_empty())
    }

    pub async fn dispatch_scheduled_prompt(
        self: &Arc<Self>,
        principal: &Principal,
        mission: &Mission,
        worker: Option<&Worker>,
        schedule_id: &helmroom_core::schedules::ScheduleId,
        schedule_name: &str,
        prompt: &str,
    ) -> Result<(), CaptainError> {
        let sid = schedule_id.as_str();
        let attributed = if worker.is_some() {
            format!(
                "[Scheduled: {schedule_name} ({sid})]\n{prompt}\n\n(Daemon timer `{sid}` woke you. To stop or remove a recurring timer once done, run `helmroom schedule delete {sid}`. Use `helmroom chat send` to report results to your parent or Captain.)"
            )
        } else {
            format!(
                "[Scheduled: {schedule_name} ({sid})]\n{prompt}\n\n(Daemon timer `{sid}` woke you. To stop or remove a recurring timer once done, run `helmroom schedule delete {sid}`. On quiet polling ticks where nothing needs the human's attention, reply with `[SILENT]`.)"
            )
        };
        if self.mode == RuntimeMode::SimulatedDemo {
            return self
                .reply_to_human_chat(principal, mission, worker, &attributed, &[])
                .await;
        }
        let sender = format!("Scheduled: {schedule_name}");
        if let Some(w) = worker {
            self.steer_worker_execution_tagged(
                principal,
                w,
                &attributed,
                WorkerReplyDestination::Human,
                QueuedTurnKind::PeerMessage,
                sender,
            )
            .await?;
        } else {
            self.preflight_live_chat(&mission.workspace_id, mission.captain_provider)?;
            self.enqueue_captain_turn(
                mission.workspace_id.clone(),
                mission.id.clone(),
                QueuedTurnKind::PeerMessage,
                sender,
                attributed,
                WorkerReplyDestination::Human,
                None,
                None,
            );
        }
        Ok(())
    }

    pub fn wake_captain_for_mission_message(
        self: &Arc<Self>,
        msg: &helmroom_core::types::MissionMessage,
    ) {
        if msg.from_mission_id.as_ref() == Some(&msg.to_mission_id) {
            return;
        }
        let sys = Principal::operator(msg.workspace_id.clone(), "system:supervisor");
        let sender_name = if let Some(ref src_mid) = msg.from_mission_id {
            let name = self
                .store
                .get_mission(&sys, src_mid)
                .map(|m| m.captain_name)
                .unwrap_or_else(|_| msg.sender_actor.clone());
            // why: mirror cross-mission peer messages into both Captain rooms so PeerConvoView and fresh-session handoffs see the thread
            let _ = self.store.send_chat_message(
                &sys,
                &msg.to_mission_id,
                None,
                None,
                Some(src_mid),
                &msg.body,
            );
            name
        } else {
            msg.sender_actor.clone()
        };
        self.wake_captain_for_peer_chat(
            &msg.workspace_id,
            &msg.to_mission_id,
            msg.from_mission_id.as_ref(),
            &sender_name,
            &msg.id,
            &msg.body,
        );
    }

    pub fn wake_captain_for_peer_chat(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        to_mission_id: &MissionId,
        from_mission_id: Option<&MissionId>,
        sender_name: &str,
        msg_id: &str,
        body: &str,
    ) {
        if self.mode != RuntimeMode::Live {
            return;
        }
        if from_mission_id == Some(to_mission_id) {
            return;
        }
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let Ok(target_mission) = self.store.get_mission(&sys, to_mission_id) else {
            return;
        };
        if target_mission.status != helmroom_core::types::MissionStatus::Active {
            return;
        }
        if self
            .preflight_live_chat(workspace_id, target_mission.captain_provider)
            .is_err()
        {
            return;
        }
        if let Some(src_mid) = from_mission_id
            && self
                .check_and_increment_peer_wake_streak(src_mid, to_mission_id)
                .is_none()
        {
            // why: prevent runaway quota burn when two peer Captains bounce replies without human intervention; message stays persisted
            let _ = self.store.record_audit(
                workspace_id,
                ActorType::Captain,
                &format!("captain:{}", src_mid.as_str()),
                "captain.peer_wake_throttled",
                to_mission_id.as_str(),
                &format!(
                    "Suppressed peer wake from {} to {} after {MAX_CONSECUTIVE_PEER_CAPTAIN_WAKES} consecutive peer wakes without human input",
                    src_mid.as_str(),
                    to_mission_id.as_str()
                ),
            );
            return;
        }
        let prompt = if let Some(src_mid) = from_mission_id {
            let reply_cmd = format!(
                "helmroom mission message {} \"<reply>\" --from-mission \"$HELMROOM_MISSION_ID\"",
                src_mid.as_str()
            );
            format!(
                "[Peer Captain message from {sender_name} ({}) | {msg_id}]:\n{}\n\n(To reply to {sender_name}, run `{reply_cmd}`. Only reply if a response is actually needed; do not send acknowledgement-only ping-pong replies. If you have nothing to report to the human right now, finish your turn with `[SILENT]`.)",
                src_mid.as_str(),
                body.trim(),
            )
        } else {
            format!(
                "[External mission message from {sender_name} | {msg_id}]:\n{}\n\n(If you have nothing to report to the human right now, finish your turn with `[SILENT]`.)",
                body.trim(),
            )
        };
        self.enqueue_captain_turn(
            workspace_id.clone(),
            to_mission_id.clone(),
            QueuedTurnKind::PeerMessage,
            sender_name.to_string(),
            prompt,
            WorkerReplyDestination::Human,
            None,
            None,
        );
    }

    fn reset_peer_wake_streaks_for(&self, mission_id: &MissionId) {
        let mut streaks = self.peer_wake_streaks.lock();
        streaks.retain(|(a, b), _| a != mission_id && b != mission_id);
    }

    fn check_and_increment_peer_wake_streak(
        &self,
        src_mid: &MissionId,
        dst_mid: &MissionId,
    ) -> Option<u32> {
        let key = if src_mid.as_str() <= dst_mid.as_str() {
            (src_mid.clone(), dst_mid.clone())
        } else {
            (dst_mid.clone(), src_mid.clone())
        };
        let mut streaks = self.peer_wake_streaks.lock();
        let count = streaks.entry(key).or_insert(0);
        if *count >= MAX_CONSECUTIVE_PEER_CAPTAIN_WAKES {
            return None;
        }
        *count = count.saturating_add(1);
        Some(*count)
    }

    fn is_captain_busy(&self, mission_id: &MissionId) -> bool {
        let cap_key = run_state_key(mission_id, None);
        let state_busy = self
            .run_states
            .lock()
            .get(&cap_key)
            .is_some_and(AgentRunStatus::is_busy);
        if state_busy {
            return true;
        }
        self.agent_inboxes
            .lock()
            .get(&cap_key)
            .is_some_and(|inbox| inbox.draining)
    }

    fn fold_pending_crew_reports_into_inbox(
        self: &Arc<Self>,
        workspace_id: &WorkspaceId,
        mission_id: &MissionId,
    ) {
        let wake = self.pending_crew_reports.lock().remove(mission_id);
        let Some(wake) = wake else {
            return;
        };
        if wake.entries.is_empty() {
            return;
        }
        let sys = Principal::operator(workspace_id.clone(), "system:supervisor");
        let Ok(mission) = self.store.get_mission(&sys, mission_id) else {
            return;
        };
        if self
            .preflight_live_chat(workspace_id, mission.captain_provider)
            .is_err()
        {
            return;
        }
        for entry in wake.entries {
            let dedupe = if entry.worker_id.is_empty() {
                Some(format!("name:{}", entry.worker_name))
            } else {
                Some(entry.worker_id)
            };
            self.enqueue_captain_turn_at(
                workspace_id.clone(),
                mission_id.clone(),
                QueuedTurnKind::CrewReport,
                entry.worker_name,
                entry.detail,
                WorkerReplyDestination::Human,
                dedupe,
                Some(entry.kind),
                entry.queued_at,
            );
        }
    }

    pub fn queue_captain_crew_report(
        self: &Arc<Self>,
        workspace_id: WorkspaceId,
        mission_id: MissionId,
        worker_id: String,
        worker_name: String,
        kind: CrewReportKind,
        detail: String,
    ) {
        if self.mode != RuntimeMode::Live {
            return;
        }
        match kind {
            CrewReportKind::ExplicitMessage => {
                if let Ok(wid) = WorkerId::parse(&worker_id) {
                    self.mark_worker_explicit_reported(&wid);
                }
            }
            CrewReportKind::TurnCompleted => {
                if let Ok(wid) = WorkerId::parse(&worker_id)
                    && self.take_worker_explicit_reported(&wid)
                {
                    return;
                }
            }
            CrewReportKind::Failed => {
                if let Ok(wid) = WorkerId::parse(&worker_id) {
                    self.clear_worker_explicit_reported(&wid);
                }
            }
        }
        let queued_at = SystemClock.now();
        if self.is_captain_busy(&mission_id) {
            self.fold_pending_crew_reports_into_inbox(&workspace_id, &mission_id);
            let dedupe = if worker_id.is_empty() {
                Some(format!("name:{worker_name}"))
            } else {
                Some(worker_id)
            };
            self.enqueue_captain_turn_at(
                workspace_id,
                mission_id,
                QueuedTurnKind::CrewReport,
                worker_name,
                detail,
                WorkerReplyDestination::Human,
                dedupe,
                Some(kind),
                queued_at,
            );
            return;
        }
        let now = std::time::Instant::now();
        let should_spawn = {
            let mut map = self.pending_crew_reports.lock();
            if let Some(wake) = map.get_mut(&mission_id) {
                wake.changed.notify_one();
                wake.last_updated_at = now;
                let same_worker: Vec<(usize, Option<CrewReportKind>)> = wake
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.worker_id == worker_id && !worker_id.is_empty())
                    .map(|(idx, e)| (idx, Some(e.kind)))
                    .collect();
                let entry = PendingCrewReport {
                    worker_id,
                    worker_name,
                    kind,
                    detail,
                    queued_at,
                };
                match merge_crew_report(&same_worker, Some(kind)) {
                    CrewReportMerge::Drop => {}
                    CrewReportMerge::Append => wake.entries.push(entry),
                    CrewReportMerge::Replace(idx) => wake.entries[idx] = entry,
                }
                false
            } else {
                map.insert(
                    mission_id.clone(),
                    PendingCaptainWake {
                        changed: Arc::default(),
                        entries: vec![PendingCrewReport {
                            worker_id,
                            worker_name,
                            kind,
                            detail,
                            queued_at,
                        }],
                        started_at: now,
                        last_updated_at: now,
                    },
                );
                true
            }
        };
        if !should_spawn {
            return;
        }
        let sup = Arc::clone(self);
        tokio::spawn(async move {
            let prefix = format!("{}:", mission_id.as_str());
            loop {
                if sup.is_captain_busy(&mission_id) {
                    break;
                }
                let snapshot = {
                    let map = sup.pending_crew_reports.lock();
                    map.get(&mission_id).map(|wake| {
                        let urgent = wake.entries.iter().any(|e| {
                            matches!(
                                e.kind,
                                CrewReportKind::Failed | CrewReportKind::ExplicitMessage
                            )
                        });
                        (
                            Arc::clone(&wake.changed),
                            wake.started_at,
                            wake.last_updated_at,
                            urgent,
                        )
                    })
                };
                let Some((changed, start, last, urgent)) = snapshot else {
                    return;
                };
                let quiet_until = last + Duration::from_millis(1200);
                let deadline = if urgent {
                    (last + Duration::from_secs(4)).min(start + Duration::from_secs(15))
                } else {
                    start + Duration::from_secs(25)
                };
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let next = if now < quiet_until {
                    quiet_until.min(deadline)
                } else {
                    // A live turn can outlast its durable running state. Recheck
                    // parentage without fetching prompts or holding a lock in SQLite.
                    let live: Vec<_> = sup
                        .run_states
                        .lock()
                        .iter()
                        .filter_map(|(key, state)| {
                            let id = key.strip_prefix(&prefix)?;
                            (id != "captain" && state.is_busy()).then(|| id.to_owned())
                        })
                        .collect();
                    let active = off_the_async_path(|| {
                        sup.store
                            .has_busy_direct_worker(&workspace_id, &mission_id, &live)
                    });
                    if matches!(active, Ok(false)) {
                        break;
                    }
                    // Fallback for state changes made outside this supervisor.
                    (now + Duration::from_secs(3)).min(deadline)
                };
                tokio::select! {
                    _ = changed.notified() => {},
                    _ = tokio::time::sleep_until(next.into()) => {},
                }
            }
            off_the_async_path(|| {
                sup.fold_pending_crew_reports_into_inbox(&workspace_id, &mission_id)
            });
        });
    }

    pub async fn interject_pair_chat(
        self: &Arc<Self>,
        principal: &Principal,
        req: &helmroom_core::contract::AdminInterjectRequest,
    ) -> Result<helmroom_core::contract::AdminInterjectResponse, CaptainError> {
        let (msg, name_a, name_b) = self.store.send_admin_pair_interject(
            principal,
            &req.mission_a,
            req.worker_a.as_ref(),
            &req.mission_b,
            req.worker_b.as_ref(),
            &req.body,
        )?;
        let ws = &principal.workspace_id;
        let rel = if req.mission_a != req.mission_b {
            self.reset_peer_wake_streaks_for(&req.mission_a);
            self.reset_peer_wake_streaks_for(&req.mission_b);
            ChatRelation::PeerCaptain
        } else {
            let sys = Principal::operator(ws.clone(), "system:supervisor");
            let parent_a = req
                .worker_a
                .as_ref()
                .and_then(|w| self.store.get_worker(&sys, w).ok())
                .and_then(|w| w.parent_worker_id);
            let parent_b = req
                .worker_b
                .as_ref()
                .and_then(|w| self.store.get_worker(&sys, w).ok())
                .and_then(|w| w.parent_worker_id);
            if req.worker_a.is_some() && req.worker_b.is_some() && parent_a == parent_b {
                ChatRelation::Sibling
            } else {
                ChatRelation::ParentChild
            }
        };

        let mut delivered_to = Vec::new();
        if self.mode == RuntimeMode::SimulatedDemo {
            let preview = truncate_preview(&req.body, 80);
            if let Some(ref wa) = req.worker_a {
                let _ = self.store.append_agent_routed_reply(
                    ws,
                    &req.mission_a,
                    wa,
                    &name_a,
                    &req.mission_b,
                    req.worker_b.as_ref(),
                    &name_b,
                    rel,
                    &format!("Copy that (Admin) - aligning with {name_b} on \"{preview}\"."),
                );
            } else {
                let _ = self.store.append_captain_routed_reply(
                    ws,
                    &req.mission_a,
                    &name_a,
                    &req.mission_b,
                    req.worker_b.as_ref(),
                    &name_b,
                    rel,
                    &format!(
                        "Acknowledged Admin guidance - syncing with {name_b} on \"{preview}\"."
                    ),
                );
            }
            delivered_to.push(name_a.clone());

            if req.mission_a != req.mission_b || req.worker_a != req.worker_b {
                if let Some(ref wb) = req.worker_b {
                    let _ = self.store.append_agent_routed_reply(
                        ws,
                        &req.mission_b,
                        wb,
                        &name_b,
                        &req.mission_a,
                        req.worker_a.as_ref(),
                        &name_a,
                        rel,
                        &format!("Got it (Admin) - coordinating with {name_a} on \"{preview}\"."),
                    );
                } else {
                    let _ = self.store.append_captain_routed_reply(
                        ws,
                        &req.mission_b,
                        &name_b,
                        &req.mission_a,
                        req.worker_a.as_ref(),
                        &name_a,
                        rel,
                        &format!(
                            "Received Admin guidance - aligning with {name_a} on \"{preview}\"."
                        ),
                    );
                }
                delivered_to.push(name_b.clone());
            }
            self.publish_latest_events(principal, 0);
            return Ok(helmroom_core::contract::AdminInterjectResponse {
                message: msg,
                delivered_to,
            });
        }

        struct PairEndpoint<'a> {
            src_mid: &'a MissionId,
            src_wid: Option<&'a WorkerId>,
            src_name: &'a str,
            dst_mid: &'a MissionId,
            dst_wid: Option<&'a WorkerId>,
            dst_name: &'a str,
        }

        let sys = Principal::operator(ws.clone(), "system:supervisor");
        let endpoints = if req.mission_a == req.mission_b && req.worker_a == req.worker_b {
            vec![PairEndpoint {
                src_mid: &req.mission_a,
                src_wid: req.worker_a.as_ref(),
                src_name: name_a.as_str(),
                dst_mid: &req.mission_b,
                dst_wid: req.worker_b.as_ref(),
                dst_name: name_b.as_str(),
            }]
        } else {
            vec![
                PairEndpoint {
                    src_mid: &req.mission_a,
                    src_wid: req.worker_a.as_ref(),
                    src_name: name_a.as_str(),
                    dst_mid: &req.mission_b,
                    dst_wid: req.worker_b.as_ref(),
                    dst_name: name_b.as_str(),
                },
                PairEndpoint {
                    src_mid: &req.mission_b,
                    src_wid: req.worker_b.as_ref(),
                    src_name: name_b.as_str(),
                    dst_mid: &req.mission_a,
                    dst_wid: req.worker_a.as_ref(),
                    dst_name: name_a.as_str(),
                },
            ]
        };

        for ep in endpoints {
            let prompt_msg = format!(
                "[Admin interjection in your conversation with {}]: {}",
                ep.dst_name, req.body
            );
            if let Some(wid) = ep.src_wid {
                if let Ok(worker) = self.store.get_worker(&sys, wid)
                    && !worker.state.is_terminal()
                    && self.preflight_live_chat(ws, worker.provider).is_ok()
                {
                    let reply_dest = WorkerReplyDestination::Agent {
                        mission_id: ep.dst_mid.clone(),
                        worker_id: ep.dst_wid.cloned(),
                        name: ep.dst_name.to_string(),
                        relation: rel,
                    };
                    if self
                        .steer_worker_execution_with_dest(&sys, &worker, &prompt_msg, reply_dest)
                        .await
                        .is_ok()
                    {
                        delivered_to.push(ep.src_name.to_string());
                    }
                }
            } else if let Ok(mission) = self.store.get_mission(&sys, ep.src_mid)
                && self
                    .preflight_live_chat(ws, mission.captain_provider)
                    .is_ok()
            {
                let reply_dest = WorkerReplyDestination::Agent {
                    mission_id: ep.dst_mid.clone(),
                    worker_id: ep.dst_wid.cloned(),
                    name: ep.dst_name.to_string(),
                    relation: rel,
                };
                if self
                    .reply_to_captain_routed(&sys, &mission, &prompt_msg, reply_dest, false)
                    .await
                    .is_ok()
                {
                    delivered_to.push(ep.src_name.to_string());
                }
            }
        }
        self.publish_latest_events(principal, 0);
        Ok(helmroom_core::contract::AdminInterjectResponse {
            message: msg,
            delivered_to,
        })
    }

    async fn reply_to_captain_routed(
        self: &Arc<Self>,
        _principal: &Principal,
        mission: &Mission,
        prompt_msg: &str,
        reply_dest: WorkerReplyDestination,
        allow_silent: bool,
    ) -> Result<(), CaptainError> {
        let ws = &mission.workspace_id;
        self.preflight_live_chat(ws, mission.captain_provider)?;
        let (kind, sender) = match &reply_dest {
            WorkerReplyDestination::Human if allow_silent => {
                (QueuedTurnKind::PeerMessage, "Queued".to_string())
            }
            WorkerReplyDestination::Human => (QueuedTurnKind::Human, "You".to_string()),
            WorkerReplyDestination::Internal => (QueuedTurnKind::PeerMessage, "Peer".to_string()),
            WorkerReplyDestination::Agent { .. } => {
                (QueuedTurnKind::AdminInterject, "Admin".to_string())
            }
        };
        self.enqueue_captain_turn(
            ws.clone(),
            mission.id.clone(),
            kind,
            sender,
            prompt_msg.to_string(),
            reply_dest,
            None,
            None,
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrewReportMerge {
    Drop,
    Append,
    Replace(usize),
}

/// Decides what a new report does to the ones already waiting from the same crewmate.
// why: messages a crewmate sent on purpose are never merged away; only automatic completion notes and repeated failures are
fn merge_crew_report(
    waiting: &[(usize, Option<CrewReportKind>)],
    new: Option<CrewReportKind>,
) -> CrewReportMerge {
    let find = |kind: CrewReportKind| {
        waiting
            .iter()
            .find(|(_, k)| *k == Some(kind))
            .map(|(idx, _)| CrewReportMerge::Replace(*idx))
    };
    let completed = find(CrewReportKind::TurnCompleted);
    match new {
        Some(CrewReportKind::TurnCompleted) if completed.is_none() && !waiting.is_empty() => {
            CrewReportMerge::Drop
        }
        Some(CrewReportKind::TurnCompleted | CrewReportKind::ExplicitMessage) => {
            completed.unwrap_or(CrewReportMerge::Append)
        }
        Some(CrewReportKind::Failed) => find(CrewReportKind::Failed)
            .or(completed)
            .unwrap_or(CrewReportMerge::Append),
        None => waiting.first().map_or(CrewReportMerge::Append, |(idx, _)| {
            CrewReportMerge::Replace(*idx)
        }),
    }
}

/// How a persisted run remembers where its reply goes and whether it may stay silent.
#[derive(serde::Serialize, serde::Deserialize)]
struct SilentReplyDest {
    allow_silent: bool,
    dest: WorkerReplyDestination,
}

fn encode_run_reply_dest(dest: &WorkerReplyDestination, allow_silent: bool) -> String {
    if allow_silent {
        serde_json::to_string(&SilentReplyDest {
            allow_silent,
            dest: dest.clone(),
        })
    } else {
        serde_json::to_string(dest)
    }
    .unwrap_or_else(|_| "\"Human\"".to_string())
}

fn decode_run_reply_dest(raw: &str) -> (WorkerReplyDestination, bool) {
    if let Ok(silent) = serde_json::from_str::<SilentReplyDest>(raw) {
        return (silent.dest, silent.allow_silent);
    }
    let dest = serde_json::from_str(raw).unwrap_or(WorkerReplyDestination::Human);
    (dest, false)
}

#[must_use]
pub fn is_silent_turn_reply(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut saw_token = false;
    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("```") {
            continue;
        }
        let stripped = line.trim_matches('`').trim();
        if stripped.is_empty() {
            continue;
        }
        if !stripped.eq_ignore_ascii_case("[SILENT]") {
            return false;
        }
        saw_token = true;
    }
    saw_token || trimmed.trim_matches('`').trim().is_empty()
}

#[must_use]
#[allow(clippy::too_many_lines)]
pub fn compose_coalesced_batch(
    items: &[QueuedInboxItem],
    is_captain: bool,
    remaining_active_crew: usize,
) -> CoalescedBatch {
    let mut human_items: Vec<&QueuedInboxItem> = Vec::new();
    let mut admin_items: Vec<&QueuedInboxItem> = Vec::new();
    let mut peer_items: Vec<&QueuedInboxItem> = Vec::new();
    let mut crew_items: Vec<&QueuedInboxItem> = Vec::new();
    for item in items {
        match item.kind {
            QueuedTurnKind::Human => human_items.push(item),
            QueuedTurnKind::AdminInterject => admin_items.push(item),
            QueuedTurnKind::PeerMessage => peer_items.push(item),
            QueuedTurnKind::CrewReport => crew_items.push(item),
        }
    }

    let has_failures = crew_items
        .iter()
        .any(|e| e.report_kind == Some(CrewReportKind::Failed));
    let allow_silent = is_captain
        && human_items.is_empty()
        && admin_items.is_empty()
        && !has_failures
        && (!crew_items.is_empty() || !peer_items.is_empty());

    let reply_dest = if let Some(first_admin) = admin_items
        .iter()
        .find(|i| matches!(i.reply_dest, WorkerReplyDestination::Agent { .. }))
    {
        first_admin.reply_dest.clone()
    } else if !human_items.is_empty() || !crew_items.is_empty() || is_captain {
        WorkerReplyDestination::Human
    } else {
        items
            .first()
            .map_or(WorkerReplyDestination::Human, |i| i.reply_dest.clone())
    };

    if items.len() == 1 {
        let only = &items[0];
        if !matches!(only.kind, QueuedTurnKind::CrewReport) {
            return CoalescedBatch {
                prompt: only.body.clone(),
                reply_dest,
                allow_silent,
                stop_epoch: 0,
            };
        }
    }

    let mut sections: Vec<String> = Vec::new();
    if !human_items.is_empty() {
        let mut lines = Vec::new();
        if human_items.len() == 1 && peer_items.is_empty() && crew_items.is_empty() {
            lines.push(human_items[0].body.clone());
        } else {
            lines.push(format!(
                "[PRIORITY: Human message{} - address the user directly first]",
                if human_items.len() == 1 { "" } else { "s" }
            ));
            for (idx, item) in human_items.iter().enumerate() {
                if human_items.len() > 1 {
                    lines.push(format!("{}. {}", idx + 1, item.body.trim()));
                } else {
                    lines.push(item.body.trim().to_string());
                }
            }
        }
        sections.push(lines.join("\n"));
    }

    if !admin_items.is_empty() {
        let lines: Vec<String> = admin_items.iter().map(|i| i.body.clone()).collect();
        sections.push(lines.join("\n"));
    }

    if !peer_items.is_empty() {
        let mut lines = Vec::new();
        if peer_items.len() > 1 || !human_items.is_empty() {
            lines.push(format!(
                "[Queued peer message{} ({} total)]",
                if peer_items.len() == 1 { "" } else { "s" },
                peer_items.len()
            ));
        }
        for item in &peer_items {
            lines.push(item.body.trim().to_string());
        }
        sections.push(lines.join("\n"));
    }

    if !crew_items.is_empty() {
        let failures: Vec<&&QueuedInboxItem> = crew_items
            .iter()
            .filter(|e| e.report_kind == Some(CrewReportKind::Failed))
            .collect();
        let reports: Vec<&&QueuedInboxItem> = crew_items
            .iter()
            .filter(|e| e.report_kind != Some(CrewReportKind::Failed))
            .collect();
        let per_item_limit = if crew_items.len() > 10 { 360 } else { 720 };
        let mut lines = Vec::new();
        if !failures.is_empty() {
            lines.push(
                "[Crewmate failure alert] One or more crewmates you spawned failed:".to_string(),
            );
            for entry in &failures {
                let wid = entry
                    .dedupe_key
                    .as_deref()
                    .filter(|s| !s.starts_with("name:"))
                    .unwrap_or("");
                if wid.is_empty() {
                    lines.push(format!(
                        "- {}: {}",
                        entry.sender,
                        truncate_preview(&entry.body, per_item_limit)
                    ));
                } else {
                    lines.push(format!(
                        "- {} ({wid}): {}",
                        entry.sender,
                        truncate_preview(&entry.body, per_item_limit)
                    ));
                }
            }
        }
        if !reports.is_empty() {
            let status_note = if remaining_active_crew == 0 {
                format!(
                    "[Crewmate fleet update] All direct crewmates have finished ({} update{}, 0 still running):",
                    reports.len(),
                    if reports.len() == 1 { "" } else { "s" }
                )
            } else {
                format!(
                    "[Crewmate fleet update] {} crewmate update{} arrived ({} still running):",
                    reports.len(),
                    if reports.len() == 1 { "" } else { "s" },
                    remaining_active_crew
                )
            };
            lines.push(status_note);
            for entry in &reports {
                let tag = if entry.report_kind == Some(CrewReportKind::ExplicitMessage) {
                    "reported"
                } else {
                    "completed"
                };
                let body = if entry.body.trim().is_empty() {
                    "(finished cleanly with no summary text)".to_string()
                } else {
                    truncate_preview(entry.body.trim(), per_item_limit)
                };
                let wid = entry
                    .dedupe_key
                    .as_deref()
                    .filter(|s| !s.starts_with("name:"))
                    .unwrap_or("");
                if wid.is_empty() {
                    lines.push(format!("- {} [{tag}]: {body}", entry.sender));
                } else {
                    lines.push(format!("- {} ({wid}) [{tag}]: {body}", entry.sender));
                }
            }
        }
        if !human_items.is_empty() {
            lines.push(
                "Answer the user's priority message(s) first, then summarize any relevant crewmate updates or failures concisely."
                    .to_string(),
            );
        } else if !failures.is_empty() && reports.is_empty() {
            lines.push(
                "Report these failures concisely and honestly to the user, explain why they failed, and suggest the exact valid model/effort or next step."
                    .to_string(),
            );
        } else if !failures.is_empty() {
            lines.push(
                "Synthesize these crewmate results and any failures concisely and report the consolidated findings/recommendations directly to the user."
                    .to_string(),
            );
        } else {
            lines.push(
                "If this is purely internal coordination (for example, you already coordinated via `helmroom chat send` or are waiting for remaining crewmates and nothing new needs the user's attention right now), reply with exactly `[SILENT]` so no redundant message is posted to the human chatroom. Otherwise, synthesize these crewmate updates concisely for the user."
                    .to_string(),
            );
        }
        sections.push(lines.join("\n"));
    }

    CoalescedBatch {
        prompt: sections.join("\n\n"),
        reply_dest,
        allow_silent,
        stop_epoch: 0,
    }
}

fn has_run_detail(status: &AgentRunStatus) -> bool {
    // AgentRunStatus::idle supplies these two placeholders even without activity.
    status.phase != "idle"
        || status.queued_turns > 0
        || !matches!(status.detail.as_str(), "" | "Ready" | "Active session")
        || status.sandbox.is_some()
        || status.waiting_on_background
}

fn run_state_key(mission_id: &MissionId, worker_id: Option<&WorkerId>) -> String {
    match worker_id {
        Some(wid) => format!("{}:{}", mission_id.as_str(), wid.as_str()),
        None => format!("{}:captain", mission_id.as_str()),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_agent_base_envs(
    token: &str,
    daemon_url: &str,
    mission_id: &str,
    worker_id: Option<&str>,
    shared_dir: &Path,
    skills_dir: &Path,
    cli_label: Option<&str>,
    account_id: Option<&str>,
) -> Vec<(String, String)> {
    let shared_s = shared_dir.display().to_string();
    let skills_s = skills_dir.display().to_string();
    let mut envs = vec![
        ("HELMROOM_TOKEN".to_string(), token.to_string()),
        ("HELMROOM_URL".to_string(), daemon_url.to_string()),
        ("HELMROOM_MISSION_ID".to_string(), mission_id.to_string()),
        ("HELMROOM_SHARED_DIR".to_string(), shared_s.clone()),
        ("HELMROOM_SKILLS_DIR".to_string(), skills_s.clone()),
        ("CAPTAIN_TOKEN".to_string(), token.to_string()),
        ("CAPTAIN_URL".to_string(), daemon_url.to_string()),
        ("CAPTAIN_MISSION_ID".to_string(), mission_id.to_string()),
        ("CAPTAIN_SHARED_DIR".to_string(), shared_s),
        ("CAPTAIN_SKILLS_DIR".to_string(), skills_s),
    ];
    if let Some(wid) = worker_id {
        envs.push(("HELMROOM_CREWMATE_ID".to_string(), wid.to_string()));
        envs.push(("HELMROOM_WORKER_ID".to_string(), wid.to_string()));
        envs.push(("CAPTAIN_CREWMATE_ID".to_string(), wid.to_string()));
        envs.push(("CAPTAIN_WORKER_ID".to_string(), wid.to_string()));
    }
    if let Some(cli) = cli_label {
        envs.push(("HELMROOM_ACCOUNT_CLI".to_string(), cli.to_string()));
        envs.push(("CAPTAIN_ACCOUNT_CLI".to_string(), cli.to_string()));
    }
    if let Some(aid) = account_id {
        envs.push(("HELMROOM_ACCOUNT_ID".to_string(), aid.to_string()));
        envs.push(("CAPTAIN_ACCOUNT_ID".to_string(), aid.to_string()));
    }
    envs
}

fn env_var_compat(primary: &str, legacy: &str) -> Option<String> {
    env::var(primary)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env::var(legacy).ok().filter(|v| !v.trim().is_empty()))
}

fn format_role_entry_for_prompt(entry: &helmroom_core::RoleEntry) -> String {
    match &entry.selector {
        helmroom_core::ModelSelector::Exact { provider, model } => {
            format!("{} / {} ({})", provider.id(), model, entry.effort.as_str())
        }
        helmroom_core::ModelSelector::Match {
            providers,
            max_cost,
        } => {
            let prov_part = if providers.is_empty() {
                "any plan".to_string()
            } else {
                providers
                    .iter()
                    .map(|p| p.id())
                    .collect::<Vec<_>>()
                    .join("|")
            };
            let cost_part = match max_cost {
                Some(tier) => format!("any {}", tier.label()),
                None => "any connected".to_string(),
            };
            format!("{cost_part} [{prov_part}] ({})", entry.effort.as_str())
        }
    }
}

fn build_captain_system_prompt(
    mission: &Mission,
    worker: Option<&Worker>,
    parent_name: Option<&str>,
    project_name: Option<&str>,
    skills_section: &str,
    crew_defaults: Option<&WorkerDefaults>,
    role_routing: Option<&helmroom_core::RoleRoutingConfig>,
) -> String {
    let mut lines = vec![
        "You are operating inside Helmroom, a local multi-agent command room desktop app."
            .to_string(),
        "Core concepts:".to_string(),
        "- Captain: A top-level coordinator agent (one per crew/mission) that talks directly with the human, plans work, delegates tasks to crewmates, and can message peer Captains.".to_string(),
        "- Crewmate: An independent specialist AI sub-agent spawned under a Captain (depth 1) or recursively under another Crewmate (depth 2, 3, ...). Each Crewmate has its own chatroom, its own provider/model/reasoning profile (running on the user's connected Claude, Codex, Gemini, Grok, OpenCode, OpenCode Go, or OpenRouter plans), access to the Captain's shared workspace directory ($HELMROOM_SHARED_DIR), and can spawn its own sub-crewmates.".to_string(),
        "- Scoped communication: To keep context clean and save tokens, agents only message direct neighbors (parent <-> direct child, siblings with the same parent, and Captain <-> Captain). Humans can chat directly in any Captain or Crewmate room.".to_string(),
        "- Shared workspace: All agents under the same Captain share $HELMROOM_SHARED_DIR (read and write files directly on disk or via `helmroom workspace`).".to_string(),
    ];
    if let Some(w) = worker {
        let parent = parent_name.unwrap_or(&mission.captain_name);
        let parent_desc = if let Some(ref pid) = w.parent_worker_id {
            format!("\"{parent}\" (id: {})", pid.as_str())
        } else {
            format!("Captain \"{parent}\"")
        };
        let role_tag = if w.role != helmroom_core::types::WorkerRole::General {
            format!(", role: {}", w.role.as_str())
        } else {
            String::new()
        };
        lines.push(format!(
            "Your identity: Crewmate \"{}\" (id: {}, depth: {}, parent: {}, title: \"{}\"{}) under Captain \"{}\" (mission: {}).",
            w.name,
            w.id.as_str(),
            w.depth,
            parent_desc,
            w.title,
            role_tag,
            mission.captain_name,
            mission.id.as_str()
        ));
        if let Some(guidance) = w.role.briefing_guidance() {
            lines.push(guidance.to_string());
        }
    } else {
        let mut head = format!(
            "Your identity: Captain \"{}\" (mission: {}).",
            mission.captain_name,
            mission.id.as_str()
        );
        if let Some(proj) = project_name {
            head.push_str(&format!(" Project: \"{proj}\"."));
        }
        if !mission.goal.trim().is_empty() {
            head.push_str(&format!(" Goal: {}", mission.goal.trim()));
        }
        lines.push(head);
    }
    lines.push(
        "Env already configured: HELMROOM_URL, HELMROOM_TOKEN, HELMROOM_MISSION_ID, HELMROOM_SHARED_DIR, HELMROOM_SKILLS_DIR, HELMROOM_ACCOUNT_CLI (crewmates also have HELMROOM_CREWMATE_ID).".to_string(),
    );
    lines.push(
        "Helmroom CLI commands (run via shell only when coordination is needed):".to_string(),
    );
    lines.push("- Plan headroom & connected seats (includes each seat's `id`, `label`, `cli_command`, `config_dir`, and remaining quota): `helmroom usage --json`".to_string());
    if worker.is_some() {
        lines.push(
            "- Spawn nested sub-crewmate (under yourself or any of your own descendants): `helmroom crewmate spawn --mission \"$HELMROOM_MISSION_ID\" --parent \"<$HELMROOM_CREWMATE_ID or descendant_id>\" --name \"<Name>\" --title \"<Short task>\" --prompt \"<Instructions>\" [--provider claude|codex|gemini|grok|opencode|opencode-go|openrouter --model <id> --reasoning low|medium|high|xhigh|max --account <account_id>]` (spawning under a descendant automatically notifies that parent crewmate)".to_string(),
        );
        lines.push(
            "- Assign or move a descendant crewmate (and its subtree) under yourself or another of your descendants: `helmroom crewmate assign <crewmate_id> --parent \"<$HELMROOM_CREWMATE_ID or descendant_id>\" --json` (automatically notifies both the new parent and the moved crewmate)".to_string(),
        );
        lines.push(
            "- Message direct parent, direct child, or sibling: `helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --from-crewmate \"$HELMROOM_CREWMATE_ID\" [--crewmate <target_crewmate_id>] \"<msg>\"` (omit --crewmate only when messaging Captain at depth 1; pass --crewmate <parent_id> when your parent is another crewmate)".to_string(),
        );
    } else {
        lines.push(
            "- Spawn crewmate (directly under you, or assigned directly under an existing crewmate via `--parent <crewmate_id>`): `helmroom crewmate spawn --mission \"$HELMROOM_MISSION_ID\" [--parent <crewmate_id>] --name \"<Name>\" --title \"<Short task>\" --prompt \"<Instructions>\" [--provider claude|codex|gemini|grok|opencode|opencode-go|openrouter --model <id> --reasoning low|medium|high|xhigh|max --account <account_id>]` (omit `--account` to auto-route to the seat with most headroom; each seat runs its configured `cli_command`, e.g. `claude-acc1`; passing `--parent <crewmate_id>` automatically notifies that parent crewmate)".to_string(),
        );
        lines.push(
            "- Assign or move an existing crewmate (and its subtree) under another crewmate or directly under you: `helmroom crewmate assign <crewmate_id> [--parent <new_parent_id>] --json` (omit `--parent` to place directly under you; automatically notifies both the new parent and the moved crewmate)".to_string(),
        );
        lines.push(
            "- Message a direct crewmate (wakes them to reply): `helmroom chat send --mission \"$HELMROOM_MISSION_ID\" --crewmate <crewmate_id> \"<msg>\"`".to_string(),
        );
        lines.push(
            "- Read a crewmate's replies: `helmroom chat list --mission \"$HELMROOM_MISSION_ID\" --crewmate <crewmate_id> --json`".to_string(),
        );
        lines.push(
            "- Message another Captain (wakes them to reply): `helmroom mission message <target_mission_id> \"<msg>\" --from-mission \"$HELMROOM_MISSION_ID\"`".to_string(),
        );
    }
    if let Some(d) = crew_defaults {
        let usage_rule = if d.allow_agent_override {
            "UNLESS `helmroom usage --json` shows that default plan has no headroom left or the human explicitly asks for another provider/model"
        } else {
            "because the user turned off agent model overrides"
        };
        lines.push(format!(
            "- Configured Crew Default: {} / {} ({}). Always omit --provider, --model, and --reasoning on `helmroom crewmate spawn` so Helmroom uses the user's configured default, {usage_rule}.",
            d.default_provider.display_name(),
            d.default_model,
            d.default_reasoning.as_str(),
        ));
    }
    lines.push(
        "- List all crewmates in this mission (every depth 1, 2, 3, ...; returns id, parent_worker_id, depth, name, title, prompt, provider, model, reasoning_effort, state, last_summary, usage): `helmroom crewmate list --mission \"$HELMROOM_MISSION_ID\" --json`"
            .to_string(),
    );
    lines.push(
        "- Friendly spin-down (pings crewmate + nested sub-crewmates for handoff notes, then stops the entire subtree cleanly): `helmroom crewmate spindown <crewmate_id> [--reason \"<why>\"] --json`"
            .to_string(),
    );
    lines.push(
        "- Hard kill (immediately stops crewmate + all nested sub-crewmates in their tracks; keeps chat history): `helmroom crewmate kill <crewmate_id> --json`"
            .to_string(),
    );
    lines.push(
        "- Destroy (hard-kills and permanently removes crewmate + all nested sub-crewmates): `helmroom crewmate destroy <crewmate_id> --json`"
            .to_string(),
    );
    if worker.is_some() {
        lines.push(
            "- Waterfall authority: You may spawn under, assign/reassign, spin down, kill, or destroy within your own subtree (yourself and your descendant sub-crewmates at any depth), never your parent, siblings, or other branches."
                .to_string(),
        );
    } else {
        lines.push(
            "- Waterfall authority: As Captain, you may spawn under, assign/reassign, spin down, kill, or destroy any crewmate in your mission at any depth (cascades down its entire subtree)."
                .to_string(),
        );
    }
    lines.push(
        "- List exact runnable models & supported reasoning levels before specifying --model or --reasoning (NEVER guess model IDs): `helmroom models [--provider <plan>] --json`"
            .to_string(),
    );
    lines.push(
        "- Shared files: `helmroom workspace list|read|write --mission \"$HELMROOM_MISSION_ID\" ...`"
            .to_string(),
    );
    lines.push(
        "- Skills library: `helmroom skill list|show|files|read|attach|detach|propose|proposals ...` (reusable skill folders live in $HELMROOM_SKILLS_DIR; propose new skills or updates to existing skills for human approval via `helmroom skill propose`)"
            .to_string(),
    );
    if worker.is_some() {
        lines.push(
            "- Durable self-wake timers (survives turn exit & daemon restart; targets yourself or your sub-crewmates; NEVER use shell sleep or in-harness timers): `helmroom schedule create --mission \"$HELMROOM_MISSION_ID\" --crewmate \"$HELMROOM_CREWMATE_ID\" --name \"<Name>\" (--in 1m | --every 1m | --cron \"0 9 * * 1-5\" | --at <RFC3339>) --prompt \"<What to check>\" --json` (manage with `helmroom schedule list|pause|resume|delete <schedule_id>`)"
                .to_string(),
        );
    } else {
        lines.push(
            "- Durable self-wake timers (survives turn exit & daemon restart; NEVER use shell sleep or in-harness timers): `helmroom schedule create --mission \"$HELMROOM_MISSION_ID\" --name \"<Name>\" (--in 1m | --every 1m | --cron \"0 9 * * 1-5\" | --at <RFC3339>) --prompt \"<What to check>\" [--crewmate <crewmate_id>] --json` (manage with `helmroom schedule list|pause|resume|delete <schedule_id>`)"
                .to_string(),
        );
        lines.push(
            concat!(
                "- Pinned notes are for durable standing rules, key commands, and lasting reference notes only. ",
                "Use `helmroom pin add|list|show|edit|delete ...` (pass `--mission \"$HELMROOM_MISSION_ID\"` to `add` and `list`). ",
                "Never pin transient status boards, handoffs, or task trackers. ",
                "Keep changing work state and handoffs in workspace files such as `STATUS.md` or `HANDOFF.md`. ",
                "Update or delete your own obsolete pins as soon as they are no longer needed (`helmroom pin delete <pin_id>`). ",
                "Human-created pins are protected. Agents may edit or delete only their own pins, ",
                "and Captains may also manage pins created by their crew.",
            ).to_string(),
        );
    }
    if mission.hillclimb_enabled {
        if worker.is_none() {
            lines.push(concat!(
                "- Write the Brief for a person who has never read the chat. Use plain English and spell out unfamiliar terms. ",
                "In `brief.summary` (up to 2,400 characters), explain what the system does, how its parts work together, what changed and what still fails. ",
                "Make each `learnings[].details` self-contained. Describe the experiment, what you discovered, why it worked or failed, and what you changed or kept as a result. ",
                "Give concrete evidence such as the before and after scores, units and sample size. Separate measured results from guesses. ",
                "In `research.findings[].takeaway`, explain the evidence and why it matters for this system. Avoid cryptic shorthand. ",
                "Link each learning to its `idea_id`, `benchmark_ids` and `finding_ids` when available. Credit `found_by` and `found_by_role`, and link the full report with a `file_path` relative to `$HELMROOM_SHARED_DIR`. ",
                "Keep sealed holdout details private."
            ).to_string());
        }
        lines.push(
            "- Hillclimb mode is ENABLED for this room: publish benchmarks, lineage, ideas, gaps & brief via `helmroom progress show|set|clear --mission \"$HELMROOM_MISSION_ID\" ...` (with sealed holdout `vault_path` locks enforced against crewmates), inspect configured specialist models anytime via `helmroom progress roles --mission \"$HELMROOM_MISSION_ID\" --json`, post inline cards via `helmroom card post|list|update --mission \"$HELMROOM_MISSION_ID\" ...` (`decision`, `notice`, `media_compare`, `ab_pick`), and spawn specialists with `--role scout|researcher|implementer|reviewer|evaluator`."
                .to_string(),
        );
        lines.push(
            "- Specialist diversification rule (IMPORTANT): You can inspect each role's allowed models and choose which provider/model/reasoning to spin up yourself (or omit model flags to auto-pick from that role's list). Whenever you spin up multiple `researcher` or `implementer` crewmates, explicitly diversify across different providers and models from their available options (checking `helmroom usage --json` and `helmroom crewmate list --mission \"$HELMROOM_MISSION_ID\" --json`) rather than putting every lane on the same model."
                .to_string(),
        );
        if let Some(cfg) = role_routing {
            let active_rules: Vec<_> = cfg.roles.iter().filter(|r| !r.entries.is_empty()).collect();
            if !active_rules.is_empty() {
                lines.push(
                    "- Specialist role models available to spin up in this room:".to_string(),
                );
                for rule in active_rules {
                    let entries = rule
                        .entries
                        .iter()
                        .map(format_role_entry_for_prompt)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let note = match rule.role {
                        helmroom_core::types::WorkerRole::Researcher
                        | helmroom_core::types::WorkerRole::Implementer => {
                            " [diversify across providers/models]"
                        }
                        helmroom_core::types::WorkerRole::Reviewer
                            if rule.avoid_author_provider =>
                        {
                            " [prefer a different provider than the author]"
                        }
                        _ => "",
                    };
                    lines.push(format!("  * {}: {entries}{note}", rule.role.as_str()));
                }
                if cfg.allow_any_free_models {
                    lines.push(
                        "  * free models: any connected `:free` / zero-cost model is allowed."
                            .to_string(),
                    );
                } else if !cfg.approved_free_models.is_empty() {
                    lines.push(format!(
                        "  * approved free models: {}",
                        cfg.approved_free_models.join(", ")
                    ));
                }
            }
        }
    } else {
        lines.push(
            "- Interactive chat cards & optional progress: `helmroom card post|list|update --mission \"$HELMROOM_MISSION_ID\" ...` (`decision`, `notice`, `media_compare`, `ab_pick`). If the room runs benchmarks or hillclimbing, `helmroom progress show|set|clear --mission \"$HELMROOM_MISSION_ID\" ...` publishes the top progress bar (and enables Hillclimb mode)."
                .to_string(),
        );
    }
    lines.push(
        "- Escalate a human decision: `helmroom inbox ask --mission \"$HELMROOM_MISSION_ID\" \"<question>\"`".to_string(),
    );
    lines.push(
        "- Private turn output vs DMs: When spawned by a Captain/crewmate or woken by a peer message, your final turn text is only a private status log and is NOT sent to any agent. Always use `helmroom chat send` when you want another agent to receive a message."
            .to_string(),
    );
    lines.push(
        "- Resource efficiency: Put complete task instructions directly in `--prompt` when spawning a crewmate; do NOT send a redundant follow-up `helmroom chat send` immediately after spawn. Large fleets automatically queue through a memory-safe concurrency pool."
            .to_string(),
    );
    lines.push(
        "- Clean turn exit (CRITICAL): Never leave background commands, sleep/poll loops, file watchers, or servers running when your turn finishes. To check back later, create a durable `helmroom schedule create` timer and exit cleanly; Helmroom also automatically wakes you when crewmates or peer Captains message you."
            .to_string(),
    );
    if worker.is_none() {
        lines.push(
            "- Silent internal wakes: On crewmate-only, peer-Captain, or polling-timer wakes with no human prompt or failure alert, reply with exactly `[SILENT]` when nothing new needs the user's attention so no redundant message is posted to the human chatroom."
                .to_string(),
        );
    }
    lines.push(
        "Keep replies concise and direct. Check `helmroom usage --json` and `helmroom models --json` before spawning crewmates so you always use valid model/effort pairs on plans with headroom. If any crewmate fails or reports a problem, report it honestly to the user instead of assuming success.".to_string(),
    );
    if !skills_section.trim().is_empty() {
        lines.push(String::new());
        lines.push(skills_section.trim().to_string());
    }
    lines.join("\n")
}

struct RunStateTarget<'a> {
    sup: &'a Supervisor,
    workspace_id: &'a WorkspaceId,
    mission_id: &'a MissionId,
    worker_id: Option<&'a WorkerId>,
    provider: ProviderPlan,
    model: &'a str,
    session_active: bool,
    started_at: Timestamp,
    pid_atom: Arc<AtomicU32>,
    last_activity_at: Arc<AtomicI64>,
}

impl RunStateTarget<'_> {
    fn touch(&self) {
        let now = SystemClock.now();
        self.last_activity_at
            .store(now.unix_secs(), Ordering::Release);
        self.sup.note_run_activity(
            self.workspace_id,
            self.mission_id,
            self.worker_id,
            now,
            None,
        );
    }

    fn note_preview(&self, preview: impl Into<String>) {
        let raw = preview.into();
        let clean = raw.trim();
        let compact: String = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        let now = SystemClock.now();
        self.last_activity_at
            .store(now.unix_secs(), Ordering::Release);
        let clipped = if compact.is_empty() {
            None
        } else {
            Some(truncate_preview(&compact, 120))
        };
        self.sup.note_run_activity(
            self.workspace_id,
            self.mission_id,
            self.worker_id,
            now,
            clipped,
        );
    }

    fn set_pid(&self, pid: Option<u32>) {
        self.pid_atom.store(pid.unwrap_or(0), Ordering::Release);
    }

    fn set(&self, phase: &str, detail: impl Into<String>) {
        self.set_with_preview(phase, detail, None);
    }

    fn set_waiting_bg(&self, detail: impl Into<String>, stderr_line: &str) {
        let clean = stderr_line.trim();
        let preview = Some(truncate_preview(&format!("stderr: {clean}"), 120));
        self.set_with_preview("waiting_bg", detail, preview);
    }

    fn set_with_preview(&self, phase: &str, detail: impl Into<String>, preview: Option<String>) {
        let now = SystemClock.now();
        self.last_activity_at
            .store(now.unix_secs(), Ordering::Release);
        let raw_pid = self.pid_atom.load(Ordering::Acquire);
        let existing_preview = if preview.is_none() {
            let key = run_state_key(self.mission_id, self.worker_id);
            self.sup
                .run_states
                .lock()
                .get(&key)
                .and_then(|st| st.last_output_preview.clone())
        } else {
            None
        };
        self.sup.set_run_state(
            self.workspace_id,
            self.mission_id,
            self.worker_id,
            AgentRunStatus {
                phase: phase.to_string(),
                detail: detail.into(),
                provider: self.provider,
                model: self.model.to_string(),
                session_active: self.session_active,
                updated_at: now,
                started_at: Some(self.started_at),
                pid: (raw_pid > 0).then_some(raw_pid),
                last_activity_at: Some(now),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: phase == "waiting_bg",
                last_output_preview: preview.or(existing_preview),
                pid_alive: (raw_pid > 0).then_some(true),
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            },
        );
    }
}

/// The `helmroom` CLI that belongs to this daemon, for copying into a sandbox.
pub(crate) fn helmroom_cli_binary() -> Option<PathBuf> {
    resolve_helmroom_cli_binary()
}

fn resolve_helmroom_cli_binary() -> Option<PathBuf> {
    if let Some(raw) = env_var_compat("HELMROOM_BIN", "CAPTAIN_BIN") {
        let candidate = PathBuf::from(raw.trim());
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let bin_name = if cfg!(windows) {
        "helmroom.exe"
    } else {
        "helmroom"
    };
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
        let mut ancestor = exe.parent();
        for _ in 0..6 {
            let Some(dir) = ancestor else {
                break;
            };
            for rel in [
                format!("target/release/{bin_name}"),
                format!("target/debug/{bin_name}"),
            ] {
                let candidate = dir.join(rel);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            ancestor = dir.parent();
        }
    }
    resolve_cli_binary("helmroom").or_else(|| resolve_cli_binary("captain"))
}

/// Builds a command for a provider CLI. Every place that starts one must use this.
pub(crate) fn provider_std_command(resolved: &Path) -> std::process::Command {
    let target = resolve_launch_target(resolved, || resolve_cli_binary("node"));
    let mut cmd = std::process::Command::new(&target.program);
    cmd.args(&target.prefix_args);
    if let Some(path) = build_augmented_path(resolved) {
        cmd.env("PATH", path);
    }
    hide_console_window(&mut cmd);
    cmd
}

pub(crate) fn provider_command(resolved: &Path) -> Command {
    Command::from(provider_std_command(resolved))
}

fn hide_console_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(WINDOWS_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = (cmd, WINDOWS_NO_WINDOW);
}

fn build_augmented_path(resolved: &Path) -> Option<std::ffi::OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(helmroom_bin) = resolve_helmroom_cli_binary()
        && let Some(dir) = helmroom_bin.parent()
    {
        dirs.push(dir.to_path_buf());
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let dir_buf = dir.to_path_buf();
        if !dirs.contains(&dir_buf) {
            dirs.push(dir_buf);
        }
    }
    if let Some(home_dir) = user_home_dir() {
        let grok_bin_dir = home_dir.join(".grok").join("bin");
        if grok_bin_dir.is_dir() && !dirs.contains(&grok_bin_dir) {
            // why: prepend ~/.grok/bin ahead of /usr/bin so Ubuntu's legacy regex grok never shadows Grok Build
            dirs.push(grok_bin_dir);
        }
    }
    if let Some(existing) = env::var_os("PATH") {
        for p in env::split_paths(&existing) {
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    // why: apps started from Finder get a PATH without Homebrew or nvm, so a `#!/usr/bin/env node` CLI cannot find node
    let resolved_dir = resolved.parent().filter(|d| d.is_absolute());
    for dir in resolved_dir
        .map(Path::to_path_buf)
        .into_iter()
        .chain(cli_search_dirs())
    {
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    if dirs.is_empty() {
        return None;
    }
    env::join_paths(dirs).ok()
}

/// The folders, in order, in which a provider CLI started from `resolved` finds a program it names without a path.
// why: a wrapper script that ends in `exec codex` runs whichever `codex` comes first here, so this is the list that says which program that is
pub(crate) fn provider_search_dirs(resolved: &Path) -> Vec<PathBuf> {
    build_augmented_path(resolved)
        .or_else(|| env::var_os("PATH"))
        .map(|path| env::split_paths(&path).collect())
        .unwrap_or_default()
}

#[cfg(unix)]
const DETACHED_SH_WRAPPER: &str = "exec 1>\"$HELMROOM_RUN_STDOUT\" 2>\"$HELMROOM_RUN_STDERR\"; \"$@\"; ec=$?; printf \"%d\\n\" \"$ec\" > \"$HELMROOM_RUN_EXIT.tmp\" && mv \"$HELMROOM_RUN_EXIT.tmp\" \"$HELMROOM_RUN_EXIT\"; exit \"$ec\"";

#[derive(Debug, Default)]
struct HarnessRunOutcome {
    observed_session_id: Option<String>,
    /// This turn already stored its session id, so finding none later means someone cleared it.
    session_persisted: bool,
    final_reply: String,
    failure_reason: String,
    delta_buf: String,
    plain_lines: Vec<String>,
    stderr_raw: String,
    raw_error_json: String,
    summary_usage: Option<StreamUsageDelta>,
    step_usages: Vec<(Option<String>, StreamUsageDelta)>,
    step_context_tokens: u64,
    fallback_context_tokens: u64,
    /// Longest cache lifetime the provider reported for the main conversation in this turn.
    cache_ttl_secs: Option<u32>,
    main_step_seen: bool,
    main_step_wrote_cache: bool,
    tool_calls_seen: u32,
    had_error_frame: bool,
    turn_result_seen: bool,
    turn_ended_seen: bool,
    exit_code: Option<i32>,
    /// The turn's sandbox failed: the VM could not be made ready, or the command could not be run in it.
    sandbox_failed: bool,
}

impl HarnessRunOutcome {
    fn succeeded_cleanly(&self) -> bool {
        self.exit_code == Some(0) && !self.had_error_frame && self.failure_reason.trim().is_empty()
    }

    fn record_step_usage(&mut self, dedup_id: Option<String>, delta: StreamUsageDelta) {
        if let Some(ref id) = dedup_id
            && let Some((_, existing)) = self
                .step_usages
                .iter_mut()
                .find(|(k, _)| k.as_deref() == Some(id.as_str()))
        {
            max_usage(existing, delta);
            return;
        }
        self.step_usages.push((dedup_id, delta));
    }

    fn observe_cache_ttl(&mut self, usage: StreamUsageDelta, is_summary: bool, is_main_step: bool) {
        if is_summary {
            // why: the summary adds in subagent calls, which write 5-minute entries that say nothing about the main conversation's cache
            let from_subagents = usage.cache_ttl_secs == Some(CACHE_TTL_5M_SECS)
                && self.main_step_seen
                && !self.main_step_wrote_cache;
            if from_subagents {
                return;
            }
        } else if is_main_step {
            self.main_step_seen = true;
            self.main_step_wrote_cache |= usage.cache_write_tokens > 0;
        } else {
            return;
        }
        self.cache_ttl_secs = self.cache_ttl_secs.max(usage.cache_ttl_secs);
    }

    fn effective_usage(&self) -> StreamUsageDelta {
        if let Some(summary) = self.summary_usage
            && !summary.is_empty()
        {
            return summary;
        }
        let mut total = StreamUsageDelta::default();
        for (_, step) in &self.step_usages {
            total.input_tokens = total.input_tokens.saturating_add(step.input_tokens);
            total.output_tokens = total.output_tokens.saturating_add(step.output_tokens);
            total.reasoning_tokens = total.reasoning_tokens.saturating_add(step.reasoning_tokens);
            total.cache_read_tokens = total
                .cache_read_tokens
                .saturating_add(step.cache_read_tokens);
            total.cache_write_tokens = total
                .cache_write_tokens
                .saturating_add(step.cache_write_tokens);
        }
        total
    }

    fn effective_context_tokens(&self, plan: ProviderPlan, model_id: &str) -> Option<u64> {
        if self.step_context_tokens > 0 {
            return Some(self.step_context_tokens);
        }
        if self.fallback_context_tokens == 0 {
            return None;
        }
        let model_ctx = lookup_model(plan, model_id).context_window;
        if self.tool_calls_seen == 0 && self.fallback_context_tokens <= model_ctx {
            return Some(self.fallback_context_tokens);
        }
        if self.tool_calls_seen > 0 {
            // why: summary frames on multi-step tool turns sum across every API call, so divide by estimated step count and clamp to the model context window when no per-step frame is present
            let steps = u64::from(self.tool_calls_seen).saturating_add(1);
            let est = self.fallback_context_tokens / steps;
            return (est > 0).then_some(est.min(model_ctx));
        }
        None
    }
}

struct DetachedRunnerHandle {
    child: Option<std::process::Child>,
    pid: u32,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
    exit_path: PathBuf,
}

enum DetachedTailOutcome {
    Exited(Box<HarnessRunOutcome>),
    ProcessLost,
}

fn is_codex_thread_lock_conflict(outcome: &HarnessRunOutcome) -> bool {
    if outcome.succeeded_cleanly() {
        return false;
    }
    let combined = format!(
        "{}\n{}\n{}\n{}",
        outcome.failure_reason, outcome.final_reply, outcome.stderr_raw, outcome.raw_error_json
    )
    .to_ascii_lowercase();
    combined.contains("thread-store conflict") || combined.contains("already has an active writer")
}

fn should_retry_without_session(outcome: &HarnessRunOutcome) -> bool {
    // why: a VM that could not start says nothing about the session, and a second try would only fail the same way more slowly
    if outcome.succeeded_cleanly() || outcome.sandbox_failed {
        return false;
    }
    let combined = format!(
        "{}\n{}\n{}\n{}",
        outcome.failure_reason, outcome.final_reply, outcome.stderr_raw, outcome.raw_error_json
    )
    .to_ascii_lowercase();
    combined.contains("no conversation found")
        || combined.contains("session not found")
        || combined.contains("invalid session")
        || combined.contains("conversation not found")
        || combined.contains("thread not found")
        || combined.contains("unknown session")
        || (combined.contains("session") && combined.contains("not found"))
        || (combined.contains("session") && combined.contains("does not exist"))
}

fn resolve_attached_skills_for_target(state_target: &RunStateTarget<'_>) -> Vec<AttachedSkillRef> {
    let sys = Principal::operator(state_target.workspace_id.clone(), "system:supervisor");
    let project_id = state_target
        .sup
        .store
        .get_mission(&sys, state_target.mission_id)
        .ok()
        .and_then(|m| m.project_id);
    state_target
        .sup
        .store
        .resolve_skills_for_node(
            state_target.workspace_id,
            project_id.as_ref(),
            Some(state_target.mission_id),
            state_target.worker_id,
        )
        .unwrap_or_default()
}

/// Stores the session id a turn just opened, unless the agent moved to another provider meanwhile.
fn persist_observed_session(target: &RunStateTarget<'_>, session_id: &str) -> bool {
    let (ws, mid, wid) = (target.workspace_id, target.mission_id, target.worker_id);
    if target
        .sup
        .turn_context_replaced(ws, mid, wid, target.provider, false)
    {
        return false;
    }
    match wid {
        Some(wid) => target
            .sup
            .store
            .update_worker_session_and_log(ws, wid, Some(session_id), None, None)
            .is_ok(),
        None => target
            .sup
            .store
            .set_captain_session(ws, mid, session_id)
            .is_ok(),
    }
}

#[allow(clippy::too_many_arguments)]
fn process_harness_line(
    line: &str,
    provider: ProviderPlan,
    run_id: Option<&str>,
    skills_dir: &str,
    attached_skills: &[AttachedSkillRef],
    observed_pulled_skills: &mut std::collections::BTreeSet<String>,
    observed_paths: &mut ObservedPaths,
    out: &mut HarnessRunOutcome,
    emitted_streaming: &mut bool,
    state_target: &mut RunStateTarget<'_>,
) {
    state_target.touch();
    if !attached_skills.is_empty() {
        let new_slugs: Vec<String> =
            detect_pulled_skill_slugs_from_tool_frame(line, skills_dir, attached_skills)
                .into_iter()
                .filter(|slug| observed_pulled_skills.insert(slug.clone()))
                .collect();
        if !new_slugs.is_empty() {
            // why: a skill is pulled a handful of times in a run, so only those lines pay for leaving the async path to write
            off_the_async_path(|| {
                let mut recorded_any = false;
                for slug in &new_slugs {
                    recorded_any |= matches!(
                        state_target.sup.store.record_skill_pull(
                            state_target.workspace_id,
                            slug,
                            state_target.mission_id,
                            state_target.worker_id,
                            run_id,
                            "harness_tool",
                        ),
                        Ok(true)
                    );
                }
                if recorded_any {
                    let sys =
                        Principal::operator(state_target.workspace_id.clone(), "system:supervisor");
                    state_target.sup.publish_latest_events(&sys, 0);
                }
            });
        }
    }
    // why: the paths come out of the tool call on this line, so the cost never grows with the number of files in the workspace
    observed_paths.observe_line(line);
    let parsed = parse_stream_frame(provider, line);
    if let Some(ref sid) = parsed.session_id
        && out.observed_session_id.is_none()
        && !matches!(parsed.event, Some(StreamEvent::SessionStarted { .. }))
    {
        if !state_target.session_active {
            out.session_persisted |=
                off_the_async_path(|| persist_observed_session(state_target, sid));
        }
        out.observed_session_id = Some(sid.clone());
        state_target.session_active = true;
    }
    if parsed.is_turn_summary {
        out.turn_result_seen = true;
        out.turn_ended_seen = true;
    } else if parsed.turn_ended {
        out.turn_ended_seen = true;
    } else if parsed.starts_tool {
        out.turn_result_seen = false;
        out.turn_ended_seen = false;
        out.tool_calls_seen = out.tool_calls_seen.saturating_add(1);
    }
    if let Some(u) = parsed.usage {
        out.observe_cache_ttl(u, parsed.is_turn_summary, parsed.usage_updates_context);
        if parsed.is_turn_summary {
            out.summary_usage = Some(u);
            let fp = u.context_footprint();
            if fp > 0 {
                out.fallback_context_tokens = fp;
            }
        } else {
            if parsed.usage_is_step_final {
                out.record_step_usage(parsed.usage_dedup_id.clone(), u);
            }
            if parsed.usage_updates_context {
                let fp = u.context_footprint();
                if fp > 0 {
                    out.step_context_tokens = fp;
                }
            }
        }
    }
    if let Some(ev) = parsed.event {
        match ev {
            StreamEvent::SessionStarted { session_id } => {
                if !state_target.session_active {
                    // why: persist new session_id immediately so crash or reboot recovery resumes the exact conversation thread
                    out.session_persisted |=
                        off_the_async_path(|| persist_observed_session(state_target, &session_id));
                }
                out.observed_session_id = Some(session_id);
                state_target.session_active = true;
                if !*emitted_streaming {
                    state_target.set("thinking", "Thinking...");
                }
            }
            StreamEvent::ToolUse { tool_name } => {
                *emitted_streaming = false;
                let preview = truncate_preview(&format!("Tool: {tool_name}"), 120);
                state_target.set_with_preview(
                    "tool",
                    format!("Running {}...", truncate_preview(&tool_name, 36)),
                    Some(preview),
                );
            }
            StreamEvent::Progress { text } => {
                let snippet = text
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| truncate_preview(l.trim(), 120));
                if !*emitted_streaming {
                    *emitted_streaming = true;
                    state_target.set_with_preview("streaming", "Writing reply...", snippet);
                } else if let Some(s) = snippet {
                    state_target.note_preview(s);
                }
                if parsed.is_delta {
                    out.delta_buf.push_str(&text);
                } else {
                    if provider == ProviderPlan::OpenRouter {
                        // why: pi retries a failed request by itself, so an answer after an error means it recovered
                        out.had_error_frame = false;
                        out.failure_reason.clear();
                    }
                    out.final_reply = text;
                }
            }
            StreamEvent::Completed { summary } => {
                if !summary.trim().is_empty() {
                    out.final_reply = summary;
                }
            }
            StreamEvent::Failed { reason } => {
                out.had_error_frame = true;
                if !reason.trim().is_empty() {
                    state_target.note_preview(format!("Error: {}", reason.trim()));
                    out.failure_reason = reason;
                } else if out.raw_error_json.is_empty() {
                    out.raw_error_json = line.chars().take(500).collect();
                }
            }
        }
    } else {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('{') {
            state_target.note_preview(trimmed);
            if out.plain_lines.len() < 40 {
                out.plain_lines.push(trimmed.to_string());
            }
        }
    }
}

fn create_private_run_file(path: &Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

#[must_use]
pub fn with_workdir_args(plan: ProviderPlan, args: &[String], workdir: &Path) -> Vec<String> {
    if plan == ProviderPlan::Grok && !args.iter().any(|a| a == "--cwd") {
        let mut out = Vec::with_capacity(args.len() + 2);
        out.push("--cwd".to_string());
        out.push(workdir.display().to_string());
        out.extend_from_slice(args);
        out
    } else {
        args.to_vec()
    }
}

#[cfg(not(windows))]
const ARGV_LIMITS: ArgvLimits = ArgvLimits {
    per_arg: 120 * 1024,
    total: 512 * 1024,
    excerpt: 48 * 1024,
};
#[cfg(windows)]
const ARGV_LIMITS: ArgvLimits = ArgvLimits {
    per_arg: 28 * 1024,
    total: 28 * 1024,
    excerpt: 10 * 1024,
};

#[derive(Debug, Clone, Copy)]
struct ArgvLimits {
    per_arg: usize,
    total: usize,
    excerpt: usize,
}

/// Moves arguments the OS would refuse into files under the workdir, leaving an excerpt and a pointer in their place.
// why: Linux rejects any single argument over 128 KiB and Windows any command line over 32 KiB, but provider CLIs take the prompt as one argument
fn spill_oversized_args(
    mut args: Vec<String>,
    workdir: &Path,
    limits: ArgvLimits,
) -> std::io::Result<Vec<String>> {
    loop {
        let total: usize = args.iter().map(String::len).sum();
        let Some(largest) = args.iter_mut().max_by_key(|a| a.len()) else {
            return Ok(args);
        };
        let fits = largest.len() <= limits.per_arg && total <= limits.total;
        // why: an argument already near excerpt size cannot shrink further, so stop instead of looping
        if fits || largest.len() <= limits.excerpt + 4_096 {
            return Ok(args);
        }
        // why: dot-directories stay out of workspace listings, and the file must outlive this turn so the agent can reread it later
        let dir = workdir.join(".helmroom").join("messages");
        std::fs::create_dir_all(&dir)?;
        let digest = blake3::hash(largest.as_bytes()).to_hex();
        let path = dir.join(format!("{}.md", &digest[..24]));
        create_private_run_file(&path)?.write_all(largest.as_bytes())?;
        let full_bytes = largest.len();
        largest.truncate(largest.floor_char_boundary(limits.excerpt));
        largest.push_str(&format!(
            "\n\n[Helmroom: only the first part of this {full_bytes}-byte message is shown above. The complete message is saved at {}. Read that whole file before you act or reply.]",
            path.display()
        ));
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_detached_harness(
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
    let effective_args = spill_oversized_args(
        with_workdir_args(provider, args, workdir),
        workdir,
        ARGV_LIMITS,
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
    let out_file = create_private_run_file(&stdout_path)?;
    let err_file = create_private_run_file(&stderr_path)?;

    #[cfg(unix)]
    let child = {
        use std::os::unix::process::CommandExt;
        drop(out_file);
        drop(err_file);
        let mut cmd = std::process::Command::new("/bin/sh");
        strip_host_provider_envs_std(&mut cmd);
        if let Some(helmroom_bin) = resolve_helmroom_cli_binary() {
            cmd.env("HELMROOM_BIN", &helmroom_bin);
            cmd.env("CAPTAIN_BIN", &helmroom_bin);
        }
        if let Some(aug_path) = build_augmented_path(resolved) {
            cmd.env("PATH", aug_path);
        }
        for (k, v) in base_envs {
            cmd.env(k, v);
        }
        for (k, v) in account_envs {
            cmd.env(k, v);
        }
        cmd.env("HELMROOM_RUN_STDOUT", &stdout_path)
            .env("HELMROOM_RUN_STDERR", &stderr_path)
            .env("HELMROOM_RUN_EXIT", &exit_path)
            .arg("-c")
            .arg(DETACHED_SH_WRAPPER)
            .arg("helmroom-runner")
            .arg(resolved)
            .args(&effective_args)
            .current_dir(workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // why: place agent CLI in its own process group with file-backed output so daemon exit or crash never sends SIGPIPE/SIGHUP
            .process_group(0);
        cmd.spawn()?
    };

    #[cfg(not(unix))]
    let child = {
        let mut cmd = provider_std_command(resolved);
        strip_host_provider_envs_std(&mut cmd);
        if let Some(helmroom_bin) = resolve_helmroom_cli_binary() {
            cmd.env("HELMROOM_BIN", &helmroom_bin);
            cmd.env("CAPTAIN_BIN", &helmroom_bin);
        }
        for (k, v) in base_envs {
            cmd.env(k, v);
        }
        for (k, v) in account_envs {
            cmd.env(k, v);
        }
        cmd.args(&effective_args)
            .current_dir(workdir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::from(err_file));
        cmd.spawn()?
    };

    let pid = child.id();
    Ok(DetachedRunnerHandle {
        child: Some(child),
        pid,
        stdout_path,
        stderr_path,
        exit_path,
    })
}

fn read_exit_code(exit_path: &Path) -> Option<i32> {
    std::fs::read_to_string(exit_path)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
}

/// Reads a run's exit code off the async path, for the places that poll for it between passes.
fn read_exit_code_off_path(exit_path: &Path) -> Option<i32> {
    off_the_async_path(|| read_exit_code(exit_path))
}

fn read_stderr_capped(stderr_path: &Path) -> String {
    let Ok(file) = std::fs::File::open(stderr_path) else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = file.take(16_384).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).to_string()
}

fn cleanup_run_files(stdout_path: &Path, stderr_path: &Path, exit_path: &Path) {
    for p in [stdout_path, stderr_path, exit_path] {
        if !p.as_os_str().is_empty() {
            let _ = std::fs::remove_file(p);
        }
    }
    if !exit_path.as_os_str().is_empty() {
        let _ = std::fs::remove_file(format!("{}.tmp", exit_path.display()));
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_stdout_file(
    stdout_file: &mut Option<std::fs::File>,
    stdout_path: &Path,
    pending: &mut StdoutLines,
    provider: ProviderPlan,
    run_id: Option<&str>,
    skills_dir: &str,
    attached_skills: &[AttachedSkillRef],
    observed_pulled_skills: &mut std::collections::BTreeSet<String>,
    observed_paths: &mut ObservedPaths,
    out: &mut HarnessRunOutcome,
    emitted_streaming: &mut bool,
    state_target: &mut RunStateTarget<'_>,
    flush_partial: bool,
) -> usize {
    let mut emit = |line: &str| {
        process_harness_line(
            line,
            provider,
            run_id,
            skills_dir,
            attached_skills,
            observed_pulled_skills,
            observed_paths,
            out,
            emitted_streaming,
            state_target,
        );
    };
    if stdout_file.is_none() && !stdout_path.as_os_str().is_empty() {
        *stdout_file = std::fs::File::open(stdout_path).ok();
    }
    let mut read = 0;
    if let Some(file) = stdout_file.as_mut() {
        let mut buf = [0u8; 8192];
        // Yield between chunks of backlog, but always drain through EOF at exit.
        while flush_partial || read < STDOUT_QUANTUM {
            match file.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    read += n;
                    pending.push(&buf[..n], &mut emit);
                }
            }
        }
    }
    if flush_partial {
        pending.finish(emit);
    }
    read
}

const STDOUT_QUANTUM: usize = 256 * 1024;

fn is_waiting_bg_stderr(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    (low.contains("root agent idle") && low.contains("background task"))
        || low.contains("waiting for background task")
        || (low.contains("waiting for") && low.contains("background task(s) to finish"))
}

fn is_benign_shim_stderr_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    let low = trimmed.to_ascii_lowercase();
    trimmed.starts_with('[') && trimmed.contains("] ") && low.contains("(host user:")
}

fn strip_benign_shim_stderr(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| !is_benign_shim_stderr_line(l))
        .collect::<Vec<_>>()
        .join("\n")
}

struct StderrDrainResult {
    active: bool,
    waiting_bg_line: Option<String>,
}

fn drain_stderr_preview(
    stderr_file: &mut Option<std::fs::File>,
    stderr_path: &Path,
    state_target: &RunStateTarget<'_>,
) -> StderrDrainResult {
    if stderr_file.is_none() && !stderr_path.as_os_str().is_empty() {
        *stderr_file = std::fs::File::open(stderr_path).ok();
    }
    let Some(file) = stderr_file.as_mut() else {
        return StderrDrainResult {
            active: false,
            waiting_bg_line: None,
        };
    };
    let mut chunk = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match file.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if chunk.len() < 8192 {
                    chunk.extend_from_slice(&buf[..n]);
                }
            }
        }
    }
    if chunk.is_empty() {
        return StderrDrainResult {
            active: false,
            waiting_bg_line: None,
        };
    }
    let text = String::from_utf8_lossy(&chunk);
    let waiting_bg_line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && is_waiting_bg_stderr(l))
        .map(ToOwned::to_owned);
    if let Some(ref bg_line) = waiting_bg_line {
        state_target.set_waiting_bg("Idle; waiting on lingering background task", bg_line);
    } else if let Some(last_line) = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !is_benign_shim_stderr_line(l))
    {
        state_target.note_preview(format!("stderr: {last_line}"));
    } else {
        state_target.touch();
    }
    StderrDrainResult {
        active: true,
        waiting_bg_line,
    }
}

/// Runs slow file-system or database work so the other tasks on this runtime thread keep moving.
fn off_the_async_path<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

/// Records what a shared workspace looks like before a run, off the async path. The record is a few bytes
/// a file and stops at a fixed size and time, however large the workspace is.
fn snapshot_shared_dir(dir: &Path) -> RunDiskSnapshot {
    off_the_async_path(|| RunDiskSnapshot::capture(dir))
}

fn record_post_run_disk_activity(
    workdir: &Path,
    pre_files: Option<&RunDiskSnapshot>,
    observed_paths: &ObservedPaths,
    state_target: &RunStateTarget<'_>,
) {
    off_the_async_path(|| {
        let changes = pre_files.map(|pre| pre.changes_since(workdir));
        let actor_name = resolve_run_actor_name(state_target);
        let changed: Vec<ChangedSharedFile<'_>> = changes
            .iter()
            .flat_map(|found| &found.changed)
            .map(|file| ChangedSharedFile {
                path: &file.path,
                size_bytes: file.size_bytes,
                mtime: file.mtime,
            })
            .collect();
        let modified: HashSet<&str> = changed.iter().map(|file| file.path).collect();
        // why: only the paths the run's own tool calls named are looked up, a few stat calls each, so this never lists the workspace
        let read_files = existing_run_files(
            workdir,
            observed_paths
                .candidates()
                .filter(|rel| !modified.contains(rel)),
        );
        let read: Vec<&str> = read_files.iter().map(String::as_str).collect();
        let store = &state_target.sup.store;
        // why: the store writes this a few hundred rows at a time and lets other writers in between, so a run that touched a large checkout never holds up a chat message
        let _ = store.record_run_disk_activity(
            state_target.workspace_id,
            state_target.mission_id,
            &actor_name,
            &changed,
            &[],
            &read,
        );
        if changes
            .as_ref()
            .is_some_and(RunDiskChanges::may_have_removed)
        {
            let _ = store
                .forget_missing_shared_files(state_target.workspace_id, state_target.mission_id);
        }
    });
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn tail_detached_harness(
    run_id: &str,
    mut child: Option<std::process::Child>,
    pid: u32,
    stdout_path: &Path,
    stderr_path: &Path,
    exit_path: &Path,
    workdir: &Path,
    provider: ProviderPlan,
    pre_files: Option<RunDiskSnapshot>,
    pid_slot: Option<(&Mutex<HashMap<WorkerId, u32>>, &WorkerId)>,
    state_target: &mut RunStateTarget<'_>,
) -> DetachedTailOutcome {
    let owned_child = child.is_some();
    // why: a turn that runs in a sandbox VM has no process on this machine; its output reaches the same run files through a task this handle stops
    let remote = state_target.sup.sandbox_run(run_id);
    let mut skills_dir = match remote.as_ref() {
        Some(remote) => remote.guest_skills_dir.lock().clone(),
        None => state_target.sup.store.skills_dir().display().to_string(),
    };
    let (attached_skills, mut observed_paths) = off_the_async_path(|| {
        (
            resolve_attached_skills_for_target(state_target),
            ObservedPaths::new(workdir),
        )
    });
    let mut observed_pulled_skills: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    if pid > 0 {
        state_target.set_pid(Some(pid));
        if let Some((pids, wid)) = pid_slot {
            pids.lock().insert(wid.clone(), pid);
        }
    }
    if owned_child {
        state_target.set("thinking", format!("Thinking ({})...", state_target.model));
    }
    // why: a sandboxed turn said "Starting VM" when it was launched; the loop below reports each later stage as the task that runs the turn reaches it
    let mut sandbox_stage = sandbox_seam::TurnStage::StartingVm;

    let mut out = HarnessRunOutcome::default();
    let mut emitted_streaming = false;
    let mut stdout_file: Option<std::fs::File> = None;
    let mut stderr_file: Option<std::fs::File> = None;
    let mut pending = StdoutLines::default();
    let mut lost_process = false;
    let mut quiet_ticks = 0u32;
    let mut bg_wait_since: Option<std::time::Instant> = None;
    let mut result_seen_at: Option<std::time::Instant> = None;
    let mut end_turn_seen_at: Option<std::time::Instant> = None;
    let mut last_stdout_at = std::time::Instant::now();
    let bg_queued_timeout_secs = state_target
        .sup
        .bg_queued_timeout_secs
        .load(Ordering::Relaxed);
    let bg_idle_timeout_secs = state_target
        .sup
        .bg_idle_timeout_secs
        .load(Ordering::Relaxed);
    let post_result_grace_secs = state_target
        .sup
        .post_result_grace_secs
        .load(Ordering::Relaxed);
    let post_end_turn_grace_secs = state_target
        .sup
        .post_end_turn_grace_secs
        .load(Ordering::Relaxed);

    // why: the last pass over a run's output is the same call in four places, and each must leave the async path like every other pass
    macro_rules! flush_stdout {
        () => {
            off_the_async_path(|| {
                drain_stdout_file(
                    &mut stdout_file,
                    stdout_path,
                    &mut pending,
                    provider,
                    Some(run_id),
                    &skills_dir,
                    &attached_skills,
                    &mut observed_pulled_skills,
                    &mut observed_paths,
                    &mut out,
                    &mut emitted_streaming,
                    state_target,
                    true,
                )
            })
        };
    }

    // why: a stop reaches a VM turn through its cancel signal while output may still be on its way; once stopped from outside, nothing more is read, so late output cannot mark the agent as busy again
    let mut stopped_from_outside = false;
    loop {
        if let Some(remote) = remote.as_ref()
            && !remote.cancel.is_cancelled()
        {
            let stage = remote.stage();
            if stage != sandbox_stage {
                sandbox_stage = stage;
                skills_dir = remote.guest_skills_dir.lock().clone();
                sandbox_seam::report_stage(state_target, remote, stage);
            }
        }
        if let Some(remote) = remote.as_ref()
            && remote.cancel.is_cancelled()
        {
            stopped_from_outside = true;
            if let Some(code) = read_exit_code_off_path(exit_path) {
                out.exit_code = Some(code);
                break;
            }
            if remote.done.is_cancelled() {
                out.exit_code = read_exit_code_off_path(exit_path);
                lost_process = out.exit_code.is_none();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            continue;
        }
        // why: reading the run files, parsing their lines and the writes that follow all block, so each pass runs off the async path and the other tasks on this thread keep moving
        let reattached = child.is_none();
        let (out_bytes, err_res, tick_exit_code, pid_gone) = off_the_async_path(|| {
            // why: a process seen alive here may end before its exit file is read below, and then the next pass finds it gone
            let pid_gone = reattached && (pid == 0 || !is_os_pid_or_group_alive(pid));
            let out_active = drain_stdout_file(
                &mut stdout_file,
                stdout_path,
                &mut pending,
                provider,
                Some(run_id),
                &skills_dir,
                &attached_skills,
                &mut observed_pulled_skills,
                &mut observed_paths,
                &mut out,
                &mut emitted_streaming,
                state_target,
                false,
            );
            let err_res = drain_stderr_preview(&mut stderr_file, stderr_path, state_target);
            (out_active, err_res, read_exit_code(exit_path), pid_gone)
        });
        let out_active = out_bytes > 0;
        if out_active {
            last_stdout_at = std::time::Instant::now();
            if out.final_reply.trim().is_empty() {
                bg_wait_since = None;
            }
        }
        if out.turn_result_seen {
            if result_seen_at.is_none() {
                result_seen_at = Some(std::time::Instant::now());
            }
        } else {
            result_seen_at = None;
        }
        if out.turn_ended_seen {
            if end_turn_seen_at.is_none() {
                end_turn_seen_at = Some(std::time::Instant::now());
            }
        } else {
            end_turn_seen_at = None;
        }
        if err_res.waiting_bg_line.is_some() && bg_wait_since.is_none() {
            bg_wait_since = Some(std::time::Instant::now());
        }
        if out_active || err_res.active {
            quiet_ticks = 0;
        } else {
            quiet_ticks = quiet_ticks.saturating_add(1);
        }

        let hung_after_result = result_seen_at.is_some_and(|since| {
            since.elapsed() >= std::time::Duration::from_secs(post_result_grace_secs)
                && last_stdout_at.elapsed()
                    >= std::time::Duration::from_secs(post_result_grace_secs.min(3))
        });
        let hung_after_end_turn = end_turn_seen_at.is_some_and(|since| {
            since.elapsed() >= std::time::Duration::from_secs(post_end_turn_grace_secs)
                && last_stdout_at.elapsed()
                    >= std::time::Duration::from_secs(post_end_turn_grace_secs)
        });
        if hung_after_result || hung_after_end_turn {
            flush_stdout!();
            if pid > 0 {
                kill_process_tree(pid, true).await;
            }
            if let Some(remote) = remote.as_ref() {
                remote.cancel.cancel();
            }
            out.exit_code = Some(
                if out.had_error_frame || !out.failure_reason.trim().is_empty() {
                    1
                } else {
                    0
                },
            );
            break;
        }

        if let Some(since) = bg_wait_since {
            let has_queued = state_target
                .sup
                .has_queued_inbox(state_target.mission_id, state_target.worker_id);
            let limit_secs = if has_queued {
                bg_queued_timeout_secs
            } else {
                bg_idle_timeout_secs
            };
            let min_stdout_quiet = limit_secs.min(10);
            if since.elapsed() >= std::time::Duration::from_secs(limit_secs)
                && last_stdout_at.elapsed() >= std::time::Duration::from_secs(min_stdout_quiet)
            {
                flush_stdout!();
                if pid > 0 {
                    kill_process_tree(pid, true).await;
                }
                if let Some(remote) = remote.as_ref() {
                    remote.cancel.cancel();
                }
                if out.final_reply.trim().is_empty()
                    && out.delta_buf.trim().is_empty()
                    && out.plain_lines.is_empty()
                {
                    out.final_reply =
                        "Stopped lingering background task automatically so queued messages could proceed."
                            .to_string();
                }
                out.exit_code = Some(0);
                break;
            }
        }

        if let Some(code) = tick_exit_code {
            out.exit_code = Some(code);
            if let Some(ref mut c) = child {
                for _ in 0..10 {
                    if matches!(c.try_wait(), Ok(Some(_))) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            }
            break;
        }

        if let Some(ref mut c) = child
            && let Ok(Some(status)) = c.try_wait()
        {
            for _ in 0..6 {
                if read_exit_code_off_path(exit_path).is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            out.exit_code = read_exit_code_off_path(exit_path).or_else(|| status.code());
            break;
        }

        // why: try_wait above already answers for a child this daemon started, and a sandboxed turn is alive until its task says it is done
        if pid_gone
            && remote
                .as_ref()
                .is_none_or(|remote| remote.done.is_cancelled())
        {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            if let Some(code) = read_exit_code_off_path(exit_path) {
                out.exit_code = Some(code);
            } else if cfg!(windows) && (out.turn_result_seen || out.turn_ended_seen) {
                // why: Windows runs have no shell wrapper to write the exit file, so a finished turn must not be repeated
                out.exit_code = Some(0);
            } else {
                lost_process = true;
            }
            break;
        }

        if out_bytes >= STDOUT_QUANTUM {
            tokio::task::yield_now().await;
            continue;
        }
        // Fast follow-up for a burst. Keep the quiet polling interval unchanged.
        let sleep_ms = match quiet_ticks {
            0..=1 => 15,
            2..=4 => 60,
            _ => 150,
        };
        tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
    }

    if let Some(remote) = remote.as_ref()
        && !remote.done.is_cancelled()
    {
        // why: the turn is over for this side, so the command in the VM is stopped and its files are copied back before anything reads the workspace or starts the next turn
        remote.cancel.cancel();
        let _ =
            tokio::time::timeout(sandbox_seam::REMOTE_FINISH_WAIT, remote.done.cancelled()).await;
    }

    if !stopped_from_outside {
        flush_stdout!();
    }
    state_target.set_pid(None);
    if let Some((pids, wid)) = pid_slot {
        pids.lock().remove(wid);
    }
    if pid > 0 && (owned_child || off_the_async_path(|| is_os_pid_or_group_alive(pid))) {
        // why: tear down and wait for the entire process group on both owned and reattached turns so no lingering child keeps holding provider session locks after the turn lock releases
        kill_process_tree(pid, false).await;
    }
    out.stderr_raw = off_the_async_path(|| read_stderr_capped(stderr_path));
    if let Some(remote) = remote.as_ref() {
        sandbox_seam::settle_outcome(state_target, remote, provider, &mut out);
    }
    record_post_run_disk_activity(workdir, pre_files.as_ref(), &observed_paths, state_target);
    if lost_process {
        DetachedTailOutcome::ProcessLost
    } else {
        DetachedTailOutcome::Exited(Box::new(out))
    }
}

/// Kills a process tree unless it was disarmed first.
struct KillOnDrop(Option<u32>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(kill_process_tree(pid, true));
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_harness_once(
    resolved: &Path,
    args: &[String],
    workdir: &PathBuf,
    provider: ProviderPlan,
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
    pid_slot: Option<(&Mutex<HashMap<WorkerId, u32>>, &WorkerId)>,
    state_target: &mut RunStateTarget<'_>,
) -> Result<HarnessRunOutcome, std::io::Error> {
    if let Some((manager, profile)) = sandbox_seam::sandbox_profile_for(state_target)? {
        // why: the agent's session lives in its VM, so a one-off run for it has to happen there too
        return run_harness_once_in_sandbox(
            resolved,
            manager,
            profile,
            args,
            workdir,
            provider,
            base_envs,
            account_envs,
            state_target,
        )
        .await;
    }
    let pre_files = snapshot_shared_dir(workdir);
    let skills_dir = state_target.sup.store.skills_dir().display().to_string();
    let (attached_skills, mut observed_paths) = off_the_async_path(|| {
        (
            resolve_attached_skills_for_target(state_target),
            ObservedPaths::new(workdir),
        )
    });
    let mut observed_pulled_skills: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();

    let effective_args = spill_oversized_args(
        with_workdir_args(provider, args, workdir),
        workdir,
        ARGV_LIMITS,
    )?;
    let mut cmd = provider_command(resolved);
    strip_host_provider_envs(&mut cmd);
    if let Some(helmroom_bin) = resolve_helmroom_cli_binary() {
        cmd.env("HELMROOM_BIN", &helmroom_bin);
        cmd.env("CAPTAIN_BIN", &helmroom_bin);
    }
    cmd.args(&effective_args)
        .current_dir(workdir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    cmd.process_group(0);
    for (k, v) in base_envs {
        cmd.env(k, v);
    }
    for (k, v) in account_envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn()?;
    let child_pid = child.id();
    // why: callers put a timeout on this future or drop it when the client goes away, and the process must not outlive it
    let mut kill_guard = KillOnDrop(child_pid);
    state_target.set_pid(child_pid);
    if let (Some((pids, wid)), Some(pid)) = (pid_slot, child_pid) {
        pids.lock().insert(wid.clone(), pid);
    }
    state_target.set("thinking", format!("Thinking ({})...", state_target.model));

    let stderr_task = child.stderr.take().map(|mut err_pipe| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = (&mut err_pipe).take(16_384).read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).to_string()
        })
    });

    let mut out = HarnessRunOutcome::default();
    let mut emitted_streaming = false;
    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            process_harness_line(
                &line,
                provider,
                None,
                &skills_dir,
                &attached_skills,
                &mut observed_pulled_skills,
                &mut observed_paths,
                &mut out,
                &mut emitted_streaming,
                state_target,
            );
        }
    }

    out.exit_code = child.wait().await.ok().and_then(|s| s.code());
    kill_guard.0 = None;
    state_target.set_pid(None);
    if let Some((pids, wid)) = pid_slot {
        pids.lock().remove(wid);
    }
    if let Some(pid) = child_pid {
        kill_process_tree(pid, false).await;
    }
    out.stderr_raw = match stderr_task {
        Some(t) => t.await.unwrap_or_default(),
        None => String::new(),
    };
    record_post_run_disk_activity(workdir, Some(&pre_files), &observed_paths, state_target);
    Ok(out)
}

/// The one-off run of an agent that lives in a sandbox: same parsing, with the command running in the agent's VM.
#[allow(clippy::too_many_arguments)]
async fn run_harness_once_in_sandbox(
    resolved: &Path,
    manager: Arc<SandboxManager>,
    profile: helmroom_core::sandbox::SandboxProfile,
    args: &[String],
    workdir: &Path,
    provider: ProviderPlan,
    base_envs: &[(String, String)],
    account_envs: &[(String, String)],
    state_target: &mut RunStateTarget<'_>,
) -> Result<HarnessRunOutcome, std::io::Error> {
    let pre_files = snapshot_shared_dir(workdir);
    let (attached_skills, mut observed_paths) = off_the_async_path(|| {
        (
            resolve_attached_skills_for_target(state_target),
            ObservedPaths::new(workdir),
        )
    });
    let mut observed_pulled_skills: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let run_files = tempfile::Builder::new()
        .prefix("helmroom-sandbox-once-")
        .tempdir()?;
    let run_id = run_files
        .path()
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "helmroom-sandbox-once".to_string());
    let (handle, remote) = sandbox_seam::spawn_sandboxed(
        state_target,
        manager,
        profile,
        resolved,
        run_files.path(),
        &run_id,
        0,
        provider,
        args,
        workdir,
        base_envs,
        account_envs,
    )?;
    // why: callers put a timeout on this future or drop it when the client goes away, and the command in the VM must not outlive it
    let _stop = sandbox_seam::CancelOnDrop(remote.cancel.clone());

    let mut out = HarnessRunOutcome::default();
    let mut emitted_streaming = false;
    let mut stdout_file: Option<std::fs::File> = None;
    let mut pending = StdoutLines::default();
    let mut sandbox_stage = sandbox_seam::TurnStage::StartingVm;
    loop {
        let done = remote.done.is_cancelled();
        let stage = remote.stage();
        if stage != sandbox_stage && !done {
            sandbox_stage = stage;
            sandbox_seam::report_stage(state_target, &remote, stage);
        }
        let read = off_the_async_path(|| {
            drain_stdout_file(
                &mut stdout_file,
                &handle.stdout_path,
                &mut pending,
                provider,
                None,
                &remote.guest_skills_dir.lock(),
                &attached_skills,
                &mut observed_pulled_skills,
                &mut observed_paths,
                &mut out,
                &mut emitted_streaming,
                state_target,
                done,
            )
        });
        if done {
            break;
        }
        if read >= STDOUT_QUANTUM {
            tokio::task::yield_now().await;
        } else {
            tokio::time::sleep(Duration::from_millis(if read > 0 { 15 } else { 120 })).await;
        }
    }
    out.exit_code = read_exit_code_off_path(&handle.exit_path);
    out.stderr_raw = off_the_async_path(|| read_stderr_capped(&handle.stderr_path));
    sandbox_seam::settle_outcome(state_target, &remote, provider, &mut out);
    record_post_run_disk_activity(workdir, Some(&pre_files), &observed_paths, state_target);
    Ok(out)
}

fn resolve_run_actor_name(state_target: &RunStateTarget<'_>) -> String {
    let sys = Principal::operator(state_target.workspace_id.clone(), "system:supervisor");
    if let Some(wid) = state_target.worker_id
        && let Ok(w) = state_target.sup.store.get_worker(&sys, wid)
    {
        if !w.name.trim().is_empty() {
            return w.name;
        }
        return w.title;
    }
    if let Ok(m) = state_target
        .sup
        .store
        .get_mission(&sys, state_target.mission_id)
        && !m.captain_name.trim().is_empty()
    {
        return m.captain_name;
    }
    "agent".to_string()
}

#[cfg(target_os = "linux")]
fn is_os_pid_alive(pid: u32) -> bool {
    let Ok(content) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    if let Some(after_comm) = content.rsplit_once(')').map(|(_, r)| r) {
        let state = after_comm.split_whitespace().next().unwrap_or("");
        return !matches!(state, "Z" | "X" | "x");
    }
    true
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_os_pid_alive(pid: u32) -> bool {
    // why: `kill -0` also succeeds for a zombie, so read the process state instead
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(out) => {
            let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
            !state.is_empty() && !state.starts_with('Z')
        }
        Err(_) => true,
    }
}

#[cfg(windows)]
fn is_os_pid_alive(pid: u32) -> bool {
    let mut cmd = std::process::Command::new("tasklist");
    cmd.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    hide_console_window(&mut cmd);
    match cmd.output() {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
        }
        _ => true,
    }
}

fn is_os_process_group_alive(pgid: u32) -> bool {
    if pgid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let stat_path = entry.path().join("stat");
            let Ok(content) = std::fs::read_to_string(stat_path) else {
                continue;
            };
            if let Some((_, after_comm)) = content.rsplit_once(')') {
                let mut fields = after_comm.split_whitespace();
                let state = fields.next().unwrap_or("");
                if matches!(state, "Z" | "X" | "x") {
                    continue;
                }
                let _ppid = fields.next();
                if let Some(pgrp_str) = fields.next()
                    && pgrp_str.parse::<u32>().ok() == Some(pgid)
                {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let pgrp = format!("-{pgid}");
        std::process::Command::new("kill")
            .args(["-0", "--", &pgrp])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        false
    }
}

fn is_os_pid_or_group_alive_now(pid: u32) -> bool {
    pid > 0 && (is_os_pid_alive(pid) || is_os_process_group_alive(pid))
}

#[cfg(target_os = "linux")]
fn is_os_pid_or_group_alive(pid: u32) -> bool {
    is_os_pid_or_group_alive_now(pid)
}

#[cfg(not(target_os = "linux"))]
fn is_os_pid_or_group_alive(pid: u32) -> bool {
    // why: without /proc each check starts a process, and status polling asks several times a second
    const MAX_AGE: Duration = Duration::from_secs(2);
    static RECENT: Mutex<BTreeMap<u32, (Instant, bool)>> = Mutex::new(BTreeMap::new());
    if pid == 0 {
        return false;
    }
    if let Some((_, alive)) = RECENT
        .lock()
        .get(&pid)
        .filter(|(at, _)| at.elapsed() < MAX_AGE)
    {
        return *alive;
    }
    let alive = is_os_pid_or_group_alive_now(pid);
    let mut recent = RECENT.lock();
    recent.retain(|_, (at, _)| at.elapsed() < MAX_AGE);
    recent.insert(pid, (Instant::now(), alive));
    alive
}

#[cfg(unix)]
async fn kill_process_tree(pid: u32, hard: bool) {
    if pid == 0 {
        return;
    }
    let sig = if hard { "-KILL" } else { "-TERM" };
    {
        let pgrp = format!("-{pid}");
        let _ = Command::new("kill")
            .args([sig, "--", &pgrp])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    let _ = Command::new("kill")
        .args([sig, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    // why: wait for the process group to actually exit and escalate to SIGKILL if needed so no child keeps holding provider session locks after returning
    let soft_polls = if hard { 10 } else { 25 };
    for _ in 0..soft_polls {
        if !is_os_pid_or_group_alive_now(pid) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    if !hard && is_os_pid_or_group_alive_now(pid) {
        {
            let pgrp = format!("-{pid}");
            let _ = Command::new("kill")
                .args(["-KILL", "--", &pgrp])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        for _ in 0..10 {
            if !is_os_pid_or_group_alive_now(pid) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    }
}

#[cfg(windows)]
async fn kill_process_tree(pid: u32, _hard: bool) {
    if pid == 0 {
        return;
    }
    // why: Windows has no TERM signal, and console programs ignore taskkill without /F
    let mut cmd = std::process::Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console_window(&mut cmd);
    let _ = Command::from(cmd).status().await;
    for _ in 0..10 {
        if !is_os_pid_or_group_alive_now(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

fn read_host_ram_mb() -> Option<(u64, u64)> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok());
        }
        if total_kb.is_some() && avail_kb.is_some() {
            break;
        }
    }
    Some((avail_kb? / 1024, total_kb? / 1024))
}

fn min_free_ram_mb(total_mb: u64) -> u64 {
    if let Some(raw) = env_var_compat("HELMROOM_MIN_FREE_RAM_MB", "CAPTAIN_MIN_FREE_RAM_MB")
        && let Ok(parsed) = raw.trim().parse::<u64>()
    {
        return parsed;
    }
    (total_mb / 10).clamp(2048, 4096)
}

/// Codex reports running totals for the whole thread; the turn is what they grew by.
fn cumulative_turn_delta(total: StreamUsageDelta, prev: &TokenUsage) -> StreamUsageDelta {
    // why: totals below the stored ones mean a new thread, whose totals are this turn
    let is_new_thread = total.input_tokens < prev.input_tokens
        || total.output_tokens < prev.output_tokens
        || total.cache_read_tokens < prev.cache_read_tokens;
    if is_new_thread {
        return total;
    }
    StreamUsageDelta {
        input_tokens: total.input_tokens.saturating_sub(prev.input_tokens),
        output_tokens: total.output_tokens.saturating_sub(prev.output_tokens),
        reasoning_tokens: total.reasoning_tokens.saturating_sub(prev.reasoning_tokens),
        cache_read_tokens: total
            .cache_read_tokens
            .saturating_sub(prev.cache_read_tokens),
        cache_write_tokens: total
            .cache_write_tokens
            .saturating_sub(prev.cache_write_tokens),
        cache_ttl_secs: None,
    }
}

fn max_usage(acc: &mut StreamUsageDelta, next: StreamUsageDelta) {
    acc.input_tokens = acc.input_tokens.max(next.input_tokens);
    acc.output_tokens = acc.output_tokens.max(next.output_tokens);
    acc.reasoning_tokens = acc.reasoning_tokens.max(next.reasoning_tokens);
    acc.cache_read_tokens = acc.cache_read_tokens.max(next.cache_read_tokens);
    acc.cache_write_tokens = acc.cache_write_tokens.max(next.cache_write_tokens);
    acc.cache_ttl_secs = acc.cache_ttl_secs.max(next.cache_ttl_secs);
}

const HOST_PROVIDER_ENV_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "OPENAI_API_KEY",
    "CODEX_HOME",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GEMINI_CLI_HOME",
    "GROK_HOME",
    "XAI_API_KEY",
    "OPENCODE_API_KEY",
    "OPENCODE_CONFIG_DIR",
    "OPENROUTER_API_KEY",
    "HELMROOM_TOKEN",
    "HELMROOM_URL",
    "HELMROOM_MISSION_ID",
    "HELMROOM_CREWMATE_ID",
    "HELMROOM_WORKER_ID",
    "HELMROOM_SHARED_DIR",
    "HELMROOM_SKILLS_DIR",
    "HELMROOM_ACCOUNT_CLI",
    "HELMROOM_ACCOUNT_ID",
    "CAPTAIN_TOKEN",
    "CAPTAIN_URL",
    "CAPTAIN_MISSION_ID",
    "CAPTAIN_CREWMATE_ID",
    "CAPTAIN_WORKER_ID",
    "CAPTAIN_SHARED_DIR",
    "CAPTAIN_SKILLS_DIR",
    "CAPTAIN_ACCOUNT_CLI",
    "CAPTAIN_ACCOUNT_ID",
];

fn strip_host_provider_envs(cmd: &mut Command) {
    for var in HOST_PROVIDER_ENV_VARS {
        cmd.env_remove(var);
    }
}

fn strip_host_provider_envs_std(cmd: &mut std::process::Command) {
    for var in HOST_PROVIDER_ENV_VARS {
        cmd.env_remove(var);
    }
}

/// True for lower-cased error text in which a provider CLI says it is not signed in, or that its credential was refused.
fn looks_like_auth_failure(lower: &str) -> bool {
    lower.contains("unauthorized")
        || lower.contains("unauthenticated")
        || lower.contains("invalid api key")
        || lower.contains("invalid_api_key")
        || lower.contains("authentication failed")
        || lower.contains("auth failed")
        || lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("token expired")
        || lower.contains("re-authenticate")
        || lower.contains("status 401")
        || lower.contains("http 401")
        || lower.contains("error 401")
}

/// Maps known provider CLI failure text to a concrete user-actionable recovery hint.
fn diagnose_harness_failure(
    resumed_session: bool,
    exit_code: Option<i32>,
    combined_error: &str,
) -> Option<&'static str> {
    let lower = combined_error.to_ascii_lowercase();

    if lower.contains("no conversation found")
        || lower.contains("session not found")
        || lower.contains("invalid session")
        || lower.contains("conversation not found")
        || lower.contains("thread not found")
        || lower.contains("unknown session")
        || lower.contains("session expired")
        || (lower.contains("session") && lower.contains("not found"))
    {
        return Some(
            "The saved provider session is no longer valid. Use Clear context in the room header and resend your message.",
        );
    }

    if lower.contains("context length exceeded")
        || lower.contains("maximum context length")
        || lower.contains("context_length_exceeded")
        || lower.contains("prompt is too long")
        || lower.contains("input is too long")
        || lower.contains("exceeds the maximum number of tokens")
        || lower.contains("too many tokens")
        || lower.contains("token limit")
    {
        return Some(
            "Conversation context is full. Use Compact context (to carry over a summary) or Clear context to start fresh.",
        );
    }

    if lower.contains("run ended with no output")
        || lower.contains("no output and no recorded error")
        || lower.contains("finished without returning a text reply")
    {
        if resumed_session {
            return Some(
                "Likely a stale, corrupted, or full resumed session. Try Clear context (or Compact context first to keep a summary), then resend.",
            );
        }
        return Some(
            "The provider CLI exited without producing a reply. Retry your message; if it repeats, verify account credentials and headroom in Settings -> Plans & Usage.",
        );
    }

    if looks_like_auth_failure(&lower) {
        return Some(
            "Account credentials are missing or expired. Reconnect this seat in Settings -> Plans & Usage.",
        );
    }

    if lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
        || lower.contains("quota exceeded")
        || lower.contains("insufficient_quota")
        || lower.contains("usage limit")
        || lower.contains("credit balance")
        || lower.contains("overloaded")
        || lower.contains("capacity")
        || lower.contains("status 429")
        || lower.contains("http 429")
        || lower.contains("error 429")
        || lower.contains("status 529")
    {
        return Some(
            "This seat hit a rate limit, quota, or provider capacity cap. Wait for reset, switch to another connected account or model in the room header, or check Settings -> Plans & Usage.",
        );
    }

    if lower.contains("model not found")
        || lower.contains("model_not_found")
        || lower.contains("unknown model")
        || lower.contains("invalid model")
        || lower.contains("unsupported model")
        || lower.contains("unsupported reasoning")
        || lower.contains("invalid effort")
        || lower.contains("invalid reasoning")
    {
        return Some(
            "The selected model or reasoning effort is not supported on this seat. Choose another model or effort level from the room header.",
        );
    }

    if lower.contains("command not found")
        || lower.contains("enoent")
        || lower.contains("not recognized as an internal or external command")
        || (lower.contains("binary not found") && lower.contains("shim"))
    {
        return Some(
            "The provider CLI could not be launched. Check that the CLI is installed and verify its CLI command path in Settings -> Plans & Usage.",
        );
    }

    if lower.contains("timed out")
        || lower.contains("etimedout")
        || lower.contains("econnrefused")
        || lower.contains("econnreset")
        || lower.contains("enotfound")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("failed to lookup address")
        || lower.contains("network is unreachable")
    {
        return Some(
            "Could not reach the provider API or the turn timed out. Check network connectivity and retry.",
        );
    }

    if resumed_session && exit_code.is_some_and(|c| c != 0) {
        return Some(
            "If this repeats, try Clear context in the room header or verify account status in Settings -> Plans & Usage.",
        );
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn resolve_harness_reply(
    provider: ProviderPlan,
    program: &str,
    final_reply: &str,
    failure_reason: &str,
    delta_buf: &str,
    plain_lines: &[String],
    stderr_raw: &str,
    raw_error_json: &str,
    exit_code: Option<i32>,
    resumed_session: bool,
) -> String {
    let stderr_filtered = strip_benign_shim_stderr(stderr_raw);
    let stderr_clean = stderr_filtered.trim();
    let exit_detail = exit_code.map_or_else(
        || "unknown status".to_string(),
        |c| format!("exit code {c}"),
    );
    let (mut candidate, is_failure_or_empty) = if !failure_reason.trim().is_empty() {
        let base = if !stderr_clean.is_empty() && !failure_reason.contains(stderr_clean) {
            let preview: String = stderr_clean.chars().take(400).collect();
            format!("{}\n{preview}", failure_reason.trim())
        } else {
            failure_reason.trim().to_string()
        };
        (base, true)
    } else if !final_reply.trim().is_empty() {
        (final_reply.trim().to_string(), false)
    } else if !delta_buf.trim().is_empty() {
        (delta_buf.trim().to_string(), false)
    } else if !plain_lines.is_empty() {
        (plain_lines.join("\n"), false)
    } else if !stderr_clean.is_empty() {
        let preview: String = stderr_clean.chars().take(600).collect();
        (
            format!(
                "{} (`{program}`, {exit_detail}) returned an error:\n{preview}",
                provider.display_name()
            ),
            true,
        )
    } else if !raw_error_json.trim().is_empty() {
        (
            format!(
                "{} (`{program}`, {exit_detail}) returned an error:\n{}",
                provider.display_name(),
                raw_error_json.trim()
            ),
            true,
        )
    } else if exit_code.is_some_and(|c| c != 0) {
        (
            format!(
                "{} (`{program}`) exited with {exit_detail} without returning output. Verify your connected account credentials in Settings -> Plans & Usage.",
                provider.display_name()
            ),
            true,
        )
    } else {
        (
            format!(
                "{} finished without returning a text reply.",
                provider.display_name()
            ),
            true,
        )
    };
    if is_failure_or_empty
        && !candidate.contains("Suggested fix:")
        && let Some(hint) = diagnose_harness_failure(resumed_session, exit_code, &candidate)
    {
        candidate.push_str("\n\nSuggested fix: ");
        candidate.push_str(hint);
    }
    // why: local chat replies are private to this workstation; outbound doctor/feedback commands handle secret redaction separately
    clamp_reply_to_message_limit(candidate)
}

/// Shortens a reply that would exceed the message limit, because the store rejects it outright otherwise.
fn clamp_reply_to_message_limit(mut reply: String) -> String {
    const NOTICE: &str = "\n\n[Reply shortened to fit the message size limit.]";
    if reply.len() > MAX_MESSAGE_BODY_BYTES {
        reply.truncate(reply.floor_char_boundary(MAX_MESSAGE_BODY_BYTES - NOTICE.len()));
        reply.push_str(NOTICE);
    }
    reply
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    raw.chars().take(max_chars).collect()
}

#[must_use]
pub const fn plan_binary_override_env(plan: ProviderPlan) -> &'static str {
    match plan {
        ProviderPlan::Claude => "HELMROOM_CLAUDE_BIN",
        ProviderPlan::Codex => "HELMROOM_CODEX_BIN",
        ProviderPlan::Gemini => "HELMROOM_GEMINI_BIN",
        ProviderPlan::Grok => "HELMROOM_GROK_BIN",
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo => "HELMROOM_OPENCODE_BIN",
        ProviderPlan::OpenRouter => "HELMROOM_PI_BIN",
    }
}

const fn legacy_plan_binary_override_env(plan: ProviderPlan) -> &'static str {
    match plan {
        ProviderPlan::Claude => "CAPTAIN_CLAUDE_BIN",
        ProviderPlan::Codex => "CAPTAIN_CODEX_BIN",
        ProviderPlan::Gemini => "CAPTAIN_GEMINI_BIN",
        ProviderPlan::Grok => "CAPTAIN_GROK_BIN",
        ProviderPlan::OpenCode | ProviderPlan::OpenCodeGo => "CAPTAIN_OPENCODE_BIN",
        ProviderPlan::OpenRouter => "CAPTAIN_PI_BIN",
    }
}

#[must_use]
pub fn grok_default_install_path(home_dir: &Path) -> PathBuf {
    let bin = if cfg!(windows) { "grok.exe" } else { "grok" };
    home_dir.join(".grok").join("bin").join(bin)
}

#[must_use]
pub fn is_legacy_regex_grok_version(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    if lower.contains("grok 1.2011")
        || lower.contains("usage: grok [-d]")
        || lower.contains("<-f config_file>")
    {
        return true;
    }
    let first_line = lower.lines().map(str::trim).find(|l| !l.is_empty());
    first_line.is_some_and(|line| {
        line.starts_with("grok 1.") && !line.contains("grok 2.") && !line.contains("unified")
    })
}

#[must_use]
pub fn is_grok_build_version(output: &str) -> bool {
    if is_legacy_regex_grok_version(output) {
        return false;
    }
    let lower = output.to_ascii_lowercase();
    lower.contains("grok 2.")
        || lower.contains("unified")
        || lower.contains("grok build")
        || output.contains("Grok")
}

fn probe_binary_version_text(path: &Path) -> Option<String> {
    let out = provider_std_command(path)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some(combined)
}

#[must_use]
pub fn is_legacy_regex_grok_binary(path: &Path) -> bool {
    probe_binary_version_text(path).is_some_and(|text| is_legacy_regex_grok_version(&text))
}

#[must_use]
pub fn is_valid_grok_build_binary(path: &Path) -> bool {
    probe_binary_version_text(path).is_some_and(|text| is_grok_build_version(&text))
}

#[must_use]
pub fn resolve_grok_binary_with_env(
    override_raw: Option<&str>,
    home_dir: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(raw) = override_raw.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = if let Some(rest) = raw.strip_prefix("~/")
            && let Some(home) = home_dir
        {
            home.join(rest)
        } else {
            PathBuf::from(raw)
        };
        if candidate.components().count() > 1 {
            if let Some(found) = find_executable_at(&candidate)
                && !is_legacy_regex_grok_binary(&found)
            {
                return Some(found);
            }
        } else if let Some(pv) = path_var {
            for dir in env::split_paths(pv) {
                if let Some(p) = find_executable_in_dir(&dir, raw)
                    && !is_legacy_regex_grok_binary(&p)
                {
                    return Some(p);
                }
            }
        }
    }
    if let Some(home) = home_dir {
        let default_install = grok_default_install_path(home);
        if default_install.is_file() && !is_legacy_regex_grok_binary(&default_install) {
            return Some(default_install);
        }
    }
    if let Some(pv) = path_var {
        for dir in env::split_paths(pv) {
            if let Some(candidate) = find_executable_in_dir(&dir, "grok")
                && is_valid_grok_build_binary(&candidate)
            {
                return Some(candidate);
            }
        }
    }
    if let Some(home) = home_dir {
        for rel in [".local/bin", ".cargo/bin", "AppData/Roaming/npm"] {
            if let Some(candidate) = find_executable_in_dir(&home.join(rel), "grok")
                && is_valid_grok_build_binary(&candidate)
            {
                return Some(candidate);
            }
        }
    }
    for sys_dir in [
        "/usr/local/bin",
        "/opt/homebrew/bin",
        "/usr/bin",
        "/bin",
        "/snap/bin",
    ] {
        if let Some(candidate) = find_executable_in_dir(Path::new(sys_dir), "grok")
            && is_valid_grok_build_binary(&candidate)
        {
            return Some(candidate);
        }
    }
    None
}

#[must_use]
pub fn resolve_cli_command(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let expanded = expand_home(trimmed);
    if expanded.components().count() > 1 {
        return find_executable_at(&expanded);
    }
    resolve_cli_binary(trimmed)
}

#[must_use]
pub fn resolve_cli_binary_for_plan(plan: ProviderPlan) -> Option<PathBuf> {
    if plan == ProviderPlan::Grok {
        let override_raw = env_var_compat("HELMROOM_GROK_BIN", "CAPTAIN_GROK_BIN");
        let home = user_home_dir();
        let path_var = env::var_os("PATH");
        return resolve_grok_binary_with_env(
            override_raw.as_deref(),
            home.as_deref(),
            path_var.as_deref(),
        );
    }
    let mut env_keys = vec![
        plan_binary_override_env(plan),
        legacy_plan_binary_override_env(plan),
    ];
    if plan == ProviderPlan::Gemini {
        env_keys.push("HELMROOM_AGY_BIN");
        env_keys.push("CAPTAIN_AGY_BIN");
    }
    for key in env_keys {
        if let Ok(raw) = env::var(key)
            && let Some(found) = resolve_cli_command(&raw)
        {
            return Some(found);
        }
    }
    resolve_cli_binary(plan.binary_name())
}

pub fn resolve_cli_binary(binary: &str) -> Option<PathBuf> {
    let path_dirs: Vec<PathBuf> = env::var_os("PATH")
        .map(|p| env::split_paths(&p).collect())
        .unwrap_or_default();
    path_dirs
        .into_iter()
        .chain(cli_search_dirs())
        .find_map(|dir| find_executable_in_dir(&dir, binary))
}

/// Where installers put CLIs, for when PATH does not list them.
fn cli_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = user_home_dir() {
        for rel in [
            ".grok/bin",
            ".local/bin",
            ".npm-global/bin",
            ".bun/bin",
            ".opencode/bin",
            ".cargo/bin",
            ".volta/bin",
            ".local/share/pnpm",
            ".yarn/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
            ".nix-profile/bin",
        ] {
            dirs.push(home.join(rel));
        }
        if cfg!(target_os = "macos") {
            dirs.push(home.join("Library/pnpm"));
        }
        if cfg!(windows) {
            for rel in [
                "AppData/Roaming/npm",
                "AppData/Local/pnpm",
                "AppData/Local/Volta/bin",
                "AppData/Local/Microsoft/WinGet/Links",
                "scoop/shims",
            ] {
                dirs.push(home.join(rel));
            }
        }
        let mut node_roots = vec![
            (home.join(".nvm/versions/node"), "bin"),
            (
                home.join(".local/share/fnm/node-versions"),
                "installation/bin",
            ),
        ];
        if cfg!(target_os = "macos") {
            node_roots.push((
                home.join("Library/Application Support/fnm/node-versions"),
                "installation/bin",
            ));
        }
        for (root, bin) in node_roots {
            if let Ok(entries) = std::fs::read_dir(root) {
                let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                versions.sort();
                dirs.extend(versions.iter().rev().map(|v| v.join(bin)));
            }
        }
    }
    if cfg!(windows) {
        if let Some(program_files) = env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(program_files).join("nodejs"));
        }
    } else {
        dirs.extend(
            [
                "/usr/local/bin",
                "/opt/homebrew/bin",
                "/usr/bin",
                "/bin",
                "/snap/bin",
            ]
            .map(PathBuf::from),
        );
    }
    dirs
}

#[must_use]
pub fn format_attachment_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let kb = bytes.saturating_add(512) / 1024;
        format!("{kb} KB")
    } else {
        let tenths = bytes.saturating_mul(10).saturating_add(512 * 1024) / (1024 * 1024);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

#[must_use]
pub fn format_chat_prompt_with_attachments(body: &str, attachments: &[ChatAttachment]) -> String {
    if attachments.is_empty() {
        return body.to_string();
    }
    let mut block = String::from(
        "[Attached files saved in $HELMROOM_SHARED_DIR - inspect directly from disk using your file/image reading tool]",
    );
    for att in attachments {
        let path_display = if att.abs_path.trim().is_empty() {
            att.rel_path.as_str()
        } else {
            att.abs_path.as_str()
        };
        let sz = format_attachment_size(att.size_bytes);
        block.push_str(&format!(
            "\n- {} ({}, {}): {}",
            att.name, att.mime_type, sz, path_display
        ));
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        block
    } else {
        format!("{trimmed}\n\n{block}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_inbox_item(
        id: &str,
        kind: QueuedTurnKind,
        sender: &str,
        body: &str,
        queued_at: i64,
        dedupe_key: Option<&str>,
        report_kind: Option<CrewReportKind>,
    ) -> QueuedInboxItem {
        QueuedInboxItem {
            id: id.to_string(),
            kind,
            sender: sender.to_string(),
            body: body.to_string(),
            reply_dest: WorkerReplyDestination::Human,
            queued_at: Timestamp::from_unix_secs(queued_at),
            dedupe_key: dedupe_key.map(str::to_string),
            report_kind,
        }
    }

    fn setup_live_supervisor() -> (tempfile::TempDir, Arc<CaptainStore>, Arc<Supervisor>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store =
            Arc::new(CaptainStore::open(tmp.path().join("captain.db")).expect("open store"));
        let sup = Arc::new(Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::Live,
            "http://127.0.0.1:0".to_string(),
        ));
        (tmp, store, sup)
    }

    const TEST_LIMITS: ArgvLimits = ArgvLimits {
        per_arg: 8_000,
        total: 12_000,
        excerpt: 1_000,
    };

    #[test]
    fn oversized_prompt_moves_to_a_private_file_with_an_inline_pointer() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let small = vec!["-p".to_string(), "hello".to_string()];
        assert_eq!(
            spill_oversized_args(small.clone(), tmp.path(), TEST_LIMITS).expect("small"),
            small
        );
        assert!(!tmp.path().join(".helmroom").exists());

        let big = "é".repeat(20_000);
        let args = vec!["-p".to_string(), big.clone()];
        let out = spill_oversized_args(args.clone(), tmp.path(), TEST_LIMITS).expect("spill");
        assert_eq!(out[0], "-p");
        assert!(out[1].starts_with("éé") && out[1].len() < 2_000);
        let dir = tmp.path().join(".helmroom").join("messages");
        let files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("dir")
            .map(|e| e.expect("entry").path())
            .collect();
        assert_eq!(files.len(), 1);
        assert!(out[1].contains(&files[0].display().to_string()));
        assert_eq!(std::fs::read_to_string(&files[0]).expect("read"), big);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&files[0])
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            spill_oversized_args(args, tmp.path(), TEST_LIMITS).expect("retry"),
            out,
            "a retry of the same turn reuses the same file"
        );
        assert!(
            helmroom_store::scan_shared_workspace_disk(tmp.path())
                .0
                .is_empty(),
            "spilled prompts stay out of workspace listings"
        );
    }

    #[test]
    fn several_large_args_are_spilled_until_the_command_line_fits() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let args = vec!["a".repeat(7_000), "b".repeat(7_500)];
        let out = spill_oversized_args(args, tmp.path(), TEST_LIMITS).expect("spill");
        assert_eq!(out[0], "a".repeat(7_000));
        assert!(out[1].contains("7500-byte message"));
    }

    #[tokio::test]
    async fn killing_a_process_tree_ends_a_real_process() {
        let mut cmd = if cfg!(windows) {
            let mut cmd = std::process::Command::new("ping");
            cmd.args(["-n", "60", "127.0.0.1"]);
            cmd
        } else {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("60");
            cmd
        };
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn");
        let pid = child.id();
        assert!(is_os_pid_or_group_alive_now(pid));
        kill_process_tree(pid, true).await;
        assert!(!child.wait().expect("wait").success());
        assert!(!is_os_pid_or_group_alive_now(pid));
    }

    #[test]
    fn provider_path_includes_the_cli_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = build_augmented_path(&tmp.path().join("codex")).expect("path");
        assert!(env::split_paths(&path).any(|dir| dir == tmp.path()));
    }

    #[cfg(windows)]
    #[test]
    fn npm_shim_keeps_multiline_prompts_intact() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let script = tmp.path().join("node_modules").join("tool").join("cli.js");
        std::fs::create_dir_all(script.parent().expect("parent")).expect("mkdir");
        std::fs::write(&script, "process.stdout.write(process.argv[2])").expect("script");
        std::fs::write(tmp.path().join("tool"), "#!/bin/sh\n").expect("sh");
        std::fs::write(
            tmp.path().join("tool.cmd"),
            "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\tool\\cli.js\" %*\r\n",
        )
        .expect("shim");
        let found = find_executable_in_dir(tmp.path(), "tool").expect("shim is found");
        let prompt = format!("line \"one\" & 100%\n{}", "x".repeat(20_000));
        let out = provider_std_command(&found)
            .arg(&prompt)
            .output()
            .expect("run");
        assert_eq!(String::from_utf8_lossy(&out.stdout), prompt);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn one_mebibyte_prompt_starts_a_real_process() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let prompt = "x".repeat(MAX_MESSAGE_BODY_BYTES);
        let mut handle = spawn_detached_harness(
            &tmp.path().join("runs"),
            "run-big",
            0,
            ProviderPlan::Codex,
            Path::new("/bin/echo"),
            &[prompt],
            tmp.path(),
            &[],
            &[],
        )
        .expect("the OS must accept the command line");
        let status = handle.child.as_mut().expect("child").wait().expect("wait");
        assert!(status.success());
        let echoed = std::fs::read_to_string(&handle.stdout_path).expect("stdout");
        assert!(echoed.contains("1048576-byte message"), "{}", echoed.len());
    }

    #[test]
    fn replies_over_the_message_limit_are_shortened_instead_of_lost() {
        assert_eq!(clamp_reply_to_message_limit("ok".to_string()), "ok");
        let long = clamp_reply_to_message_limit("é".repeat(MAX_MESSAGE_BODY_BYTES));
        assert!(long.len() <= MAX_MESSAGE_BODY_BYTES && long.len() > MAX_MESSAGE_BODY_BYTES - 8);
        assert!(long.ends_with("message size limit.]"));
    }

    #[test]
    fn lite_states_keep_idle_agents_with_extra_information() {
        let mut idle =
            AgentRunStatus::idle(ProviderPlan::Claude, "model", false, SystemClock.now());
        assert!(!has_run_detail(&idle));
        idle.detail.clear();
        assert!(!has_run_detail(&idle));
        assert!(has_run_detail(&AgentRunStatus {
            detail: "Paused by operator".into(),
            ..idle.clone()
        }));
        assert!(has_run_detail(&AgentRunStatus {
            queued_turns: 1,
            ..idle.clone()
        }));
        assert!(has_run_detail(&AgentRunStatus {
            waiting_on_background: true,
            ..idle.clone()
        }));
        assert!(has_run_detail(&AgentRunStatus {
            sandbox: Some(SandboxRunNote {
                stage: "running".into(),
                provider: "local".into(),
                detail: String::new()
            }),
            ..idle
        }));
    }

    #[test]
    fn agent_state_events_carry_the_run_status_in_write_order() {
        let (_tmp, _store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let mid = MissionId::parse("m-status").expect("mid");
        let mut rx = sup.subscribe_events();
        let mut status =
            AgentRunStatus::idle(ProviderPlan::Claude, "model-x", true, SystemClock.now());
        for phase in ["thinking", "idle"] {
            status.phase = phase.to_string();
            sup.set_run_state(&ws, &mid, None, status.clone());
        }
        for phase in ["thinking", "idle"] {
            let ev = rx.try_recv().expect("event");
            assert_eq!(ev.kind, "agent.state");
            assert_eq!(ev.run_status.expect("run_status").phase, phase);
        }
    }

    #[test]
    fn provider_probe_is_cached_until_invalidated() {
        let (_tmp, _store, sup) = setup_live_supervisor();
        let real = sup.probe_providers();
        let marker = vec![ProviderStatus {
            detail: "cached".to_string(),
            ..real[0].clone()
        }];
        *sup.provider_probe_cache.lock() = Some((Instant::now(), marker.clone()));
        assert_eq!(sup.probe_providers(), marker);
        sup.invalidate_provider_probe_cache();
        assert_eq!(sup.probe_providers(), real);
        if let Some(expired) = Instant::now().checked_sub(PROVIDER_PROBE_TTL) {
            *sup.provider_probe_cache.lock() = Some((expired, marker));
            assert_eq!(sup.probe_providers(), real);
        }
    }

    #[test]
    fn is_silent_turn_reply_handles_tokens_whitespace_and_real_messages() {
        assert!(is_silent_turn_reply("[SILENT]"));
        assert!(is_silent_turn_reply(" [silent] "));
        assert!(is_silent_turn_reply("`[SILENT]`"));
        assert!(is_silent_turn_reply("  ``[Silent]``\n"));
        assert!(is_silent_turn_reply("[SILENT]\n\n[SILENT]"));
        assert!(is_silent_turn_reply("[SILENT]\n`[silent]`\n"));
        assert!(is_silent_turn_reply("```\n[SILENT]\n```"));
        assert!(is_silent_turn_reply(""));
        assert!(is_silent_turn_reply("   \t\n  "));
        assert!(!is_silent_turn_reply("SILENT"));
        assert!(!is_silent_turn_reply("[SILENT] done"));
        assert!(!is_silent_turn_reply("Status update: [SILENT]"));
        assert!(!is_silent_turn_reply("[SILENT]\nActual follow-up"));
        assert!(!is_silent_turn_reply(
            "All crewmates completed their tasks."
        ));
    }

    #[test]
    fn resolve_harness_reply_preserves_local_chat_words_packages_and_paths() {
        let body = "Updated task-oriented desktop-app and disk-activity docs for lyot@0.1.5 and icon@2x.png at file:///home/alice/project/README.md";
        let out = resolve_harness_reply(
            ProviderPlan::Claude,
            "claude",
            body,
            "",
            "",
            &[],
            "",
            "",
            Some(0),
            false,
        );
        assert_eq!(out, body);
        assert!(!out.contains("[REDACTED]"));
        assert!(!out.contains("[REDACTED_EMAIL]"));
        assert!(!out.contains("<user>"));
    }

    #[test]
    fn compose_coalesced_batch_allow_silent_rules() {
        let crew_report = make_inbox_item(
            "q-1",
            QueuedTurnKind::CrewReport,
            "Scout",
            "Finished step 1",
            100,
            Some("w-1"),
            Some(CrewReportKind::ExplicitMessage),
        );
        let crew_only = compose_coalesced_batch(std::slice::from_ref(&crew_report), true, 1);
        assert!(crew_only.allow_silent);
        assert!(crew_only.prompt.contains("[SILENT]"));

        let worker_batch = compose_coalesced_batch(std::slice::from_ref(&crew_report), false, 0);
        assert!(!worker_batch.allow_silent);

        let human_item = make_inbox_item(
            "q-2",
            QueuedTurnKind::Human,
            "You",
            "Give me a status report",
            101,
            None,
            None,
        );
        let human_only = compose_coalesced_batch(std::slice::from_ref(&human_item), true, 0);
        assert!(!human_only.allow_silent);

        let mixed = compose_coalesced_batch(&[human_item, crew_report.clone()], true, 1);
        assert!(!mixed.allow_silent);
        assert!(!mixed.prompt.contains("reply with exactly `[SILENT]`"));

        let failed_item = make_inbox_item(
            "q-3",
            QueuedTurnKind::CrewReport,
            "Builder",
            "Compilation failed",
            102,
            Some("w-2"),
            Some(CrewReportKind::Failed),
        );
        let with_failure = compose_coalesced_batch(&[crew_report, failed_item], true, 0);
        assert!(!with_failure.allow_silent);
        assert!(
            !with_failure
                .prompt
                .contains("reply with exactly `[SILENT]`")
        );
    }

    #[test]
    fn build_captain_system_prompt_mentions_silent_only_for_captain() {
        let (_tmp, store, _sup) = setup_live_supervisor();
        let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
        let mission = store
            .create_mission(
                &op,
                "Queue Mission",
                "Keep chatroom clean",
                "",
                "main",
                ProviderPlan::Claude,
            )
            .expect("create mission");
        let worker = store
            .spawn_worker(
                &op,
                &mission.id,
                "Scout",
                "Inspect queue",
                ProviderPlan::Claude,
            )
            .expect("spawn worker");

        let captain_prompt =
            build_captain_system_prompt(&mission, None, None, None, "", None, None);
        assert!(captain_prompt.contains("[SILENT]"));

        let worker_prompt = build_captain_system_prompt(
            &mission,
            Some(&worker),
            Some(&mission.captain_name),
            None,
            "",
            None,
            None,
        );
        assert!(!worker_prompt.contains("[SILENT]"));
    }

    #[test]
    fn upsert_inbox_item_keeps_explicit_over_completed_in_queue() {
        let (_tmp, _store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let mid = MissionId::parse("m-dedupe").expect("mid");

        let explicit = make_inbox_item(
            "q-1",
            QueuedTurnKind::CrewReport,
            "Scout",
            "Explicit findings",
            100,
            Some("w-1"),
            Some(CrewReportKind::ExplicitMessage),
        );
        let completed = make_inbox_item(
            "q-2",
            QueuedTurnKind::CrewReport,
            "Scout",
            "Truncated completion excerpt",
            101,
            Some("w-1"),
            Some(CrewReportKind::TurnCompleted),
        );
        assert!(sup.upsert_inbox_item(&ws, &mid, None, explicit));
        assert!(!sup.upsert_inbox_item(&ws, &mid, None, completed));

        let batch = sup
            .pop_coalesced_batch(&ws, &mid, None, 0)
            .expect("pop batch");
        assert!(batch.allow_silent);
        assert!(batch.prompt.contains("Explicit findings"));
        assert!(!batch.prompt.contains("Truncated completion excerpt"));
    }

    #[test]
    fn finalize_worker_turn_suppresses_completed_after_explicit_report_and_preserves_failed() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Coordinate", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let worker = store
            .spawn_worker(&op, &mission.id, "Scout", "Work", ProviderPlan::Claude)
            .expect("worker");
        let _ = store
            .transition_worker(&op, &worker.id, WorkerTransition::Start, Some("started"))
            .expect("start worker");

        let cap_key = run_state_key(&mission.id, None);
        sup.set_run_state(
            &ws,
            &mission.id,
            None,
            AgentRunStatus {
                phase: "thinking".to_string(),
                detail: "Busy".to_string(),
                provider: mission.captain_provider,
                model: mission.captain_model.clone(),
                session_active: false,
                updated_at: SystemClock.now(),
                started_at: Some(SystemClock.now()),
                pid: None,
                last_activity_at: Some(SystemClock.now()),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: None,
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            },
        );
        sup.agent_inboxes
            .lock()
            .entry(cap_key.clone())
            .or_default()
            .draining = true;

        sup.mark_worker_explicit_reported(&worker.id);
        let ok_outcome = HarnessRunOutcome {
            final_reply: "Finished cleanly".to_string(),
            exit_code: Some(0),
            ..HarnessRunOutcome::default()
        };
        sup.finalize_worker_turn(
            ws.clone(),
            mission.id.clone(),
            &worker.id,
            worker.name.clone(),
            worker.provider,
            worker.model.clone(),
            "claude",
            false,
            &WorkerReplyDestination::Internal,
            &ok_outcome,
            "run-ok-1",
        );

        let updated = store.get_worker(&op, &worker.id).expect("get worker");
        assert_eq!(updated.state, WorkerState::ReadyForReview);
        assert!(
            !sup.has_queued_inbox(&mission.id, None),
            "TurnCompleted wake must be suppressed when worker already reported explicitly"
        );

        let _ = store
            .transition_worker(&op, &worker.id, WorkerTransition::Steer, Some("turn 2"))
            .expect("steer worker");
        sup.clear_worker_explicit_reported(&worker.id);
        sup.finalize_worker_turn(
            ws.clone(),
            mission.id.clone(),
            &worker.id,
            worker.name.clone(),
            worker.provider,
            worker.model.clone(),
            "claude",
            false,
            &WorkerReplyDestination::Internal,
            &ok_outcome,
            "run-ok-2",
        );
        let batch_turn2 = sup
            .pop_coalesced_batch(&ws, &mission.id, None, 0)
            .expect("second turn without explicit report must queue TurnCompleted");
        assert!(batch_turn2.prompt.contains("[completed]"));

        let _ = store
            .transition_worker(&op, &worker.id, WorkerTransition::Steer, Some("turn 3"))
            .expect("steer worker 3");
        sup.agent_inboxes
            .lock()
            .entry(cap_key)
            .or_default()
            .draining = true;
        sup.mark_worker_explicit_reported(&worker.id);
        let fail_outcome = HarnessRunOutcome {
            failure_reason: "fatal crash".to_string(),
            had_error_frame: true,
            exit_code: Some(1),
            ..HarnessRunOutcome::default()
        };
        sup.finalize_worker_turn(
            ws.clone(),
            mission.id.clone(),
            &worker.id,
            worker.name.clone(),
            worker.provider,
            worker.model.clone(),
            "claude",
            false,
            &WorkerReplyDestination::Internal,
            &fail_outcome,
            "run-fail-3",
        );
        let batch_fail = sup
            .pop_coalesced_batch(&ws, &mission.id, None, 0)
            .expect("Failed alert must never be suppressed after explicit report");
        assert!(batch_fail.prompt.contains("[Crewmate failure alert]"));
        assert!(!batch_fail.allow_silent);
    }

    #[test]
    fn evict_queued_crew_report_evicts_non_failed_and_preserves_failed_human_and_newer() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Evict test", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let w1 = WorkerId::parse("w-one").expect("w1");
        let w2 = WorkerId::parse("w-two").expect("w2");
        let w3 = WorkerId::parse("w-three").expect("w3");

        sup.set_run_state(
            &ws,
            &mission.id,
            None,
            AgentRunStatus {
                phase: "thinking".to_string(),
                detail: "Running".to_string(),
                provider: mission.captain_provider,
                model: mission.captain_model.clone(),
                session_active: false,
                updated_at: Timestamp::from_unix_secs(200),
                started_at: Some(Timestamp::from_unix_secs(190)),
                pid: None,
                last_activity_at: Some(Timestamp::from_unix_secs(200)),
                queued_turns: 0,
                queued_human_turns: 0,
                queued_auto_turns: 0,
                queued_items: Vec::new(),
                waiting_on_background: false,
                last_output_preview: None,
                pid_alive: None,
                cache_ttl_secs: None,
                cache_touched_at: None,
                last_turn_cache_read_tokens: 0,
                last_turn_cache_write_tokens: 0,
                last_turn_input_tokens: 0,
                sandbox: None,
            },
        );

        let _ = sup.upsert_inbox_item(
            &ws,
            &mission.id,
            None,
            make_inbox_item(
                "q-1",
                QueuedTurnKind::CrewReport,
                "One",
                "Report from one",
                150,
                Some(w1.as_str()),
                Some(CrewReportKind::ExplicitMessage),
            ),
        );
        let _ = sup.upsert_inbox_item(
            &ws,
            &mission.id,
            None,
            make_inbox_item(
                "q-2",
                QueuedTurnKind::CrewReport,
                "Two",
                "Crash from two",
                150,
                Some(w2.as_str()),
                Some(CrewReportKind::Failed),
            ),
        );
        let _ = sup.upsert_inbox_item(
            &ws,
            &mission.id,
            None,
            make_inbox_item(
                "q-3",
                QueuedTurnKind::CrewReport,
                "Three",
                "Newer report from three",
                250,
                Some(w3.as_str()),
                Some(CrewReportKind::TurnCompleted),
            ),
        );
        let _ = sup.upsert_inbox_item(
            &ws,
            &mission.id,
            None,
            make_inbox_item(
                "q-4",
                QueuedTurnKind::Human,
                "You",
                "Human priority ping",
                140,
                None,
                None,
            ),
        );

        let removed_w1 =
            sup.evict_queued_crew_report(&ws, &mission.id, &w1, Timestamp::from_unix_secs(200));
        assert_eq!(removed_w1, 1);

        let removed_w2 =
            sup.evict_queued_crew_report(&ws, &mission.id, &w2, Timestamp::from_unix_secs(200));
        assert_eq!(removed_w2, 0, "Failed alerts must never be evicted");

        let removed_w3 =
            sup.evict_queued_crew_report(&ws, &mission.id, &w3, Timestamp::from_unix_secs(200));
        assert_eq!(
            removed_w3, 0,
            "Reports newer than up_to_ts must not be evicted"
        );

        let (cap_state, _) = sup.get_mission_run_states(&mission, &[]);
        assert_eq!(cap_state.queued_turns, 3);
        assert_eq!(cap_state.queued_human_turns, 1);
        assert_eq!(cap_state.queued_auto_turns, 2);

        let batch = sup
            .pop_coalesced_batch(&ws, &mission.id, None, 0)
            .expect("remaining batch");
        assert!(!batch.prompt.contains("Report from one"));
        assert!(batch.prompt.contains("Crash from two"));
        assert!(batch.prompt.contains("Newer report from three"));
        assert!(batch.prompt.contains("Human priority ping"));
    }

    #[tokio::test]
    async fn finished_turn_triggers_debounced_usage_refresh_for_its_provider() {
        let (tmp, store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        store
            .create_provider_account(
                &op,
                &helmroom_core::contract::CreateAccountRequest {
                    provider: ProviderPlan::Codex,
                    label: "Codex".to_string(),
                    auth_method: "device_oauth".to_string(),
                    workspace_ref: String::new(),
                    cli_command: String::new(),
                    config_dir: tmp.path().join("codex-home").display().to_string(),
                    env_var_name: "CODEX_HOME".to_string(),
                    secret_value: String::new(),
                    is_default: true,
                },
            )
            .expect("codex account");
        let mission = store
            .create_mission(&op, "Cap", "Coordinate", "", "main", ProviderPlan::Codex)
            .expect("mission");
        sup.usage_refresher()
            .set_timing(crate::live_probe::LiveUsageTiming {
                post_turn_debounce: std::time::Duration::from_millis(20),
                ..Default::default()
            });
        sup.usage_refresher().set_automatic(true);
        let mut events = sup.subscribe_events();
        sup.finalize_captain_turn(
            ws,
            &mission.id,
            "Cap",
            ProviderPlan::Codex,
            "gpt-5.4".to_string(),
            "codex",
            false,
            &WorkerReplyDestination::Internal,
            true,
            &HarnessRunOutcome {
                final_reply: "done".to_string(),
                exit_code: Some(0),
                ..HarnessRunOutcome::default()
            },
            "run-usage-hook",
        );
        let updated = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let ev = events.recv().await.expect("event stream open");
                if ev.kind == "usage.updated" {
                    return ev;
                }
            }
        })
        .await
        .expect("usage refresh after the turn");
        assert_eq!(updated.summary, ProviderPlan::Codex.display_name());
    }

    #[test]
    fn finalize_captain_turn_respects_allow_silent_invariant() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Silent test", "", "main", ProviderPlan::Claude)
            .expect("mission");

        let silent_outcome = HarnessRunOutcome {
            observed_session_id: Some("sess-silent-1".to_string()),
            final_reply: "[SILENT]".to_string(),
            summary_usage: Some(StreamUsageDelta {
                input_tokens: 120,
                output_tokens: 10,
                reasoning_tokens: 0,
                cache_read_tokens: 40,
                cache_write_tokens: 0,
                cache_ttl_secs: None,
            }),
            exit_code: Some(0),
            ..HarnessRunOutcome::default()
        };
        sup.finalize_captain_turn(
            ws.clone(),
            &mission.id,
            &mission.captain_name,
            mission.captain_provider,
            mission.captain_model.clone(),
            "claude",
            false,
            &WorkerReplyDestination::Human,
            true,
            &silent_outcome,
            "run-silent-1",
        );

        let msgs_after_silent = store
            .list_chat_messages(&op, &mission.id, None)
            .expect("list chat");
        assert!(
            msgs_after_silent.is_empty(),
            "allow_silent=true with [SILENT] must not persist a human chat message"
        );
        let refreshed = store.get_mission(&op, &mission.id).expect("get mission");
        assert_eq!(
            refreshed.captain_session_id.as_deref(),
            Some("sess-silent-1")
        );
        assert!(refreshed.usage.input_tokens >= 120);
        let (cap_state, _) = sup.get_mission_run_states(&refreshed, &[]);
        assert_eq!(cap_state.phase, "idle");
        let audits = store.list_audit(&op, 20).expect("list audit");
        assert!(audits.iter().any(|a| a.action == "captain.turn_silent"));

        sup.finalize_captain_turn(
            ws,
            &mission.id,
            &mission.captain_name,
            mission.captain_provider,
            mission.captain_model,
            "claude",
            true,
            &WorkerReplyDestination::Human,
            false,
            &silent_outcome,
            "run-human-1",
        );
        let msgs_after_human = store
            .list_chat_messages(&op, &mission.id, None)
            .expect("list chat after human");
        assert_eq!(
            msgs_after_human.len(),
            1,
            "allow_silent=false must persist reply even when model emits [SILENT]"
        );
        assert_eq!(msgs_after_human[0].body, "[SILENT]");
    }

    #[test]
    fn system_prompt_teaches_durable_self_wake_timers_to_captains_and_crewmates() {
        let (_tmp, store, _sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws, "operator");
        let mission = store
            .create_mission(
                &op,
                "TimerCap",
                "Timer prompt test",
                "",
                "main",
                ProviderPlan::Claude,
            )
            .expect("mission");
        let cap_prompt = build_captain_system_prompt(&mission, None, None, None, "", None, None);
        assert!(cap_prompt.contains("helmroom schedule create"));
        assert!(cap_prompt.contains("--in 1m"));
        assert!(cap_prompt.contains("--every 1m"));
        assert!(cap_prompt.contains("helmroom pin add|list|show|edit|delete"));

        let worker = store
            .spawn_worker(
                &op,
                &mission.id,
                "Poll task",
                "Watch build",
                ProviderPlan::Claude,
            )
            .expect("worker");
        let worker_prompt =
            build_captain_system_prompt(&mission, Some(&worker), None, None, "", None, None);
        assert!(worker_prompt.contains("helmroom schedule create"));
        assert!(worker_prompt.contains("--crewmate \"$HELMROOM_CREWMATE_ID\""));
        assert!(worker_prompt.contains("--in 1m"));
    }

    #[test]
    fn captain_prompt_reserves_pins_for_durable_notes_and_teaches_cleanup() {
        let (_tmp, store, _sup) = setup_live_supervisor();
        let op = Principal::operator(WorkspaceId::default_workspace(), "local");
        let mission = store
            .create_mission(&op, "Pins", "Reference", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let cap_prompt = build_captain_system_prompt(&mission, None, None, None, "", None, None);
        assert!(
            cap_prompt
                .contains("durable standing rules, key commands, and lasting reference notes only")
        );
        assert!(
            cap_prompt.contains("Never pin transient status boards, handoffs, or task trackers")
        );
        assert!(cap_prompt.contains("`STATUS.md` or `HANDOFF.md`"));
        assert!(cap_prompt.contains("Update or delete your own obsolete pins"));
        assert!(cap_prompt.contains("helmroom pin delete <pin_id>"));
        assert!(cap_prompt.contains("Human-created pins are protected"));
    }

    #[test]
    fn hillclimb_briefing_exposes_role_models_and_diversification_rule() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let op = Principal::operator(WorkspaceId::default_workspace(), "local");
        let mission = store
            .create_mission(&op, "Remnant", "Climb", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let mission = store
            .enable_mission_hillclimb(&op, &mission.id)
            .expect("enable hillclimb");
        store
            .put_default_role_routing(
                &op,
                &helmroom_core::RoleRoutingConfig {
                    roles: vec![
                        helmroom_core::RoleRouting {
                            role: helmroom_core::types::WorkerRole::Researcher,
                            strategy: helmroom_core::RoleStrategy::Council,
                            entries: vec![
                                helmroom_core::RoleEntry {
                                    id: "r1".into(),
                                    selector: helmroom_core::ModelSelector::Exact {
                                        provider: ProviderPlan::Claude,
                                        model: "claude-opus-4-6".into(),
                                    },
                                    effort: ReasoningEffort::High,
                                },
                                helmroom_core::RoleEntry {
                                    id: "r2".into(),
                                    selector: helmroom_core::ModelSelector::Exact {
                                        provider: ProviderPlan::Gemini,
                                        model: "gemini-4-neon".into(),
                                    },
                                    effort: ReasoningEffort::High,
                                },
                            ],
                            avoid_author_provider: false,
                        },
                        helmroom_core::RoleRouting {
                            role: helmroom_core::types::WorkerRole::Implementer,
                            strategy: helmroom_core::RoleStrategy::Council,
                            entries: vec![helmroom_core::RoleEntry {
                                id: "i1".into(),
                                selector: helmroom_core::ModelSelector::Exact {
                                    provider: ProviderPlan::Codex,
                                    model: "gpt-5.4".into(),
                                },
                                effort: ReasoningEffort::High,
                            }],
                            avoid_author_provider: false,
                        },
                    ],
                    allow_any_free_models: true,
                    approved_free_models: Vec::new(),
                },
            )
            .expect("save routing");
        let prompt = sup.render_node_system_prompt(&mission, None, None, None);
        assert!(prompt.contains("helmroom progress roles"));
        assert!(prompt.contains("explicitly diversify across different providers and models"));
        assert!(prompt.contains("claude / claude-opus-4-6 (high), gemini / gemini-4-neon (high) [diversify across providers/models]"));
        assert!(
            prompt.contains(
                "implementer: codex / gpt-5.4 (high) [diversify across providers/models]"
            )
        );
        assert!(prompt.contains("any connected `:free` / zero-cost model is allowed"));
        for field in [
            "brief.summary",
            "learnings[].details",
            "research.findings[].takeaway",
            "file_path",
            "idea_id",
            "benchmark_ids",
        ] {
            assert!(prompt.contains(field), "missing {field}");
        }
        store
            .put_mission_role_routing(
                &op,
                &mission.id,
                &helmroom_core::RoleRoutingConfig::default(),
            )
            .expect("override the inherited pools with an empty list");
        let overridden = sup.render_node_system_prompt(&mission, None, None, None);
        assert!(!overridden.contains("implementer: codex / gpt-5.4"));
        store
            .delete_mission_role_routing(&op, &mission.id)
            .expect("restore the defaults");
        assert_eq!(
            sup.render_node_system_prompt(&mission, None, None, None),
            prompt
        );
    }

    fn outcome_from_lines(
        sup: &Supervisor,
        mission: &Mission,
        provider: ProviderPlan,
        lines: &[&str],
    ) -> HarnessRunOutcome {
        let mut target = RunStateTarget {
            sup,
            workspace_id: &mission.workspace_id,
            mission_id: &mission.id,
            worker_id: None,
            provider,
            model: &mission.captain_model,
            session_active: true,
            started_at: SystemClock.now(),
            pid_atom: Arc::new(AtomicU32::new(0)),
            last_activity_at: Arc::new(AtomicI64::new(0)),
        };
        let mut out = HarnessRunOutcome {
            exit_code: Some(0),
            ..HarnessRunOutcome::default()
        };
        for line in lines {
            process_harness_line(
                line,
                provider,
                None,
                "",
                &[],
                &mut std::collections::BTreeSet::new(),
                &mut ObservedPaths::new(Path::new("")),
                &mut out,
                &mut false,
                &mut target,
            );
        }
        out
    }

    #[test]
    fn a_run_records_the_files_its_tool_calls_read_changed_and_deleted() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws, "operator");
        let mission = store
            .create_mission(&op, "Cap", "Files", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let shared = store.shared_workspace_dir(&mission.id);
        for rel in ["notes.md", "docs/plan.md", "docs/old.md", "docs/unread.md"] {
            let path = shared.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, "before").expect("write");
        }
        // why: the bulk of a real workspace is files no tool call ever names, and none of them may cost anything per line
        for i in 0..400 {
            let path = shared.join(format!("bulk/dir-{}/file-{i}.rs", i % 7));
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(path, "x").expect("write");
        }
        let target = RunStateTarget {
            sup: &sup,
            workspace_id: &mission.workspace_id,
            mission_id: &mission.id,
            worker_id: None,
            provider: ProviderPlan::Claude,
            model: &mission.captain_model,
            session_active: true,
            started_at: SystemClock.now(),
            pid_atom: Arc::new(AtomicU32::new(0)),
            last_activity_at: Arc::new(AtomicI64::new(0)),
        };
        let run = |lines: &[String], during: &dyn Fn()| {
            let mut target = RunStateTarget {
                pid_atom: Arc::clone(&target.pid_atom),
                last_activity_at: Arc::clone(&target.last_activity_at),
                ..target
            };
            let before = snapshot_shared_dir(&shared);
            let mut observed = ObservedPaths::new(&shared);
            let mut out = HarnessRunOutcome::default();
            for line in lines {
                process_harness_line(
                    line,
                    ProviderPlan::Claude,
                    None,
                    "",
                    &[],
                    &mut std::collections::BTreeSet::new(),
                    &mut observed,
                    &mut out,
                    &mut false,
                    &mut target,
                );
            }
            during();
            record_post_run_disk_activity(&shared, Some(&before), &observed, &target);
        };
        let tool = |name: &str, input: serde_json::Value| {
            serde_json::json!({
                "type": "assistant",
                "message": { "content": [{ "type": "tool_use", "name": name, "input": input }] },
            })
            .to_string()
        };

        run(
            &[
                tool(
                    "Read",
                    serde_json::json!({ "file_path": shared.join("notes.md").display().to_string() }),
                ),
                tool("Bash", serde_json::json!({ "command": "cat docs/plan.md docs/missing.md" })),
                tool("Write", serde_json::json!({ "file_path": "reports/new.md", "content": "new" })),
                tool("Bash", serde_json::json!({ "command": "rm docs/old.md" })),
                r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"docs/unread.md"}]}}"#.to_string(),
            ],
            &|| {
                std::fs::create_dir_all(shared.join("reports")).expect("mkdir");
                std::fs::write(shared.join("reports/new.md"), "new").expect("write");
                std::fs::write(shared.join("docs/plan.md"), "rewritten by the run").expect("write");
            },
        );
        let listed = |path: &str| {
            let (files, _) = store
                .list_shared_workspace(&op, &mission.id)
                .expect("workspace");
            files.into_iter().find(|f| f.path == path)
        };
        let captain = mission.captain_name.clone();
        let notes = listed("notes.md").expect("notes.md");
        assert_eq!(
            notes.read_by,
            vec![captain.clone()],
            "a file a tool call read"
        );
        let plan = listed("docs/plan.md").expect("docs/plan.md");
        assert_eq!(plan.updated_by, captain, "a file the run rewrote");
        assert!(
            plan.read_by.is_empty(),
            "a rewritten file is not also a read"
        );
        let new = listed("reports/new.md").expect("reports/new.md");
        assert_eq!(new.updated_by, captain);
        assert!(new.read_by.is_empty());
        let unread = listed("docs/unread.md").expect("docs/unread.md");
        assert!(
            unread.read_by.is_empty(),
            "a file only a tool result listed"
        );
        assert_eq!(
            unread.updated_by, "agent",
            "a file no run touched has no author row"
        );
        let old = listed("docs/old.md").expect("docs/old.md");
        assert_eq!(old.read_by, vec![captain], "a file named by a command");

        run(
            &[tool(
                "Bash",
                serde_json::json!({ "command": "rm docs/plan.md" }),
            )],
            &|| std::fs::remove_file(shared.join("docs/plan.md")).expect("remove"),
        );
        assert!(listed("docs/plan.md").is_none());
        // why: a file put back by someone else shows whether the deleted file's author row was really forgotten
        std::fs::write(shared.join("docs/plan.md"), "restored by hand").expect("write");
        let restored = listed("docs/plan.md").expect("docs/plan.md");
        assert_eq!(restored.updated_by, "agent");
        assert!(restored.read_by.is_empty());
    }

    #[test]
    fn finished_claude_turns_publish_verified_cache_telemetry() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let op = Principal::operator(ws.clone(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Cache", "", "main", ProviderPlan::Claude)
            .expect("mission");
        store
            .set_captain_session(&ws, &mission.id, "sess-1")
            .expect("session");
        let mut events = sup.subscribe_events();
        let mut finish = |lines: &[&str]| {
            let outcome = outcome_from_lines(&sup, &mission, ProviderPlan::Claude, lines);
            sup.finalize_captain_turn(
                ws.clone(),
                &mission.id,
                &mission.captain_name,
                ProviderPlan::Claude,
                mission.captain_model.clone(),
                "claude",
                true,
                &WorkerReplyDestination::Human,
                false,
                &outcome,
                "run-cache",
            );
            let mut idle = None;
            while let Ok(ev) = events.try_recv() {
                idle = ev.run_status.filter(|st| st.phase == "idle").or(idle);
            }
            let row = store.get_mission(&op, &mission.id).expect("mission");
            let (from_api, _) = sup.get_mission_run_states(&row, &[]);
            let from_event = idle.expect("idle agent.state event");
            for st in [&from_api, &from_event] {
                assert_eq!(st.cache_ttl_secs, row.cache_ttl_secs);
                assert_eq!(st.cache_touched_at, row.cache_touched_at);
                assert_eq!(
                    st.last_turn_cache_read_tokens,
                    row.last_turn_cache_read_tokens
                );
            }
            row.cache_telemetry()
        };

        let wrote_1h = finish(&[
            r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"m1","role":"assistant","content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":936,"cache_read_input_tokens":142670,"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":936}}}}"#,
            r#"{"type":"assistant","parent_tool_use_id":"t1","message":{"id":"m2","role":"assistant","content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":50,"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":50,"ephemeral_1h_input_tokens":0}}}}"#,
            r#"{"type":"result","is_error":false,"result":"ok","usage":{"input_tokens":2,"cache_creation_input_tokens":936,"cache_read_input_tokens":142670,"output_tokens":5}}"#,
        ]);
        assert_eq!(wrote_1h.ttl_secs, Some(3_600));
        assert_eq!(wrote_1h.read_tokens, 142_670);
        assert_eq!(wrote_1h.write_tokens, 936);
        assert_eq!(wrote_1h.input_tokens, 2);
        assert!(wrote_1h.touched_at.is_some());

        let read_only = finish(&[
            r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"m3","role":"assistant","content":[{"type":"text","text":"ok"}],"usage":{"input_tokens":3,"cache_creation_input_tokens":0,"cache_read_input_tokens":143000,"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":0}}}}"#,
            r#"{"type":"assistant","parent_tool_use_id":"t2","message":{"id":"m4","role":"assistant","content":[{"type":"text","text":"sub"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":50,"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":50,"ephemeral_1h_input_tokens":0}}}}"#,
            r#"{"type":"result","is_error":false,"result":"ok","usage":{"input_tokens":5,"cache_creation_input_tokens":50,"cache_read_input_tokens":143000,"output_tokens":10,"cache_creation":{"ephemeral_5m_input_tokens":50,"ephemeral_1h_input_tokens":0}}}"#,
        ]);
        assert_eq!(
            read_only.ttl_secs,
            Some(3_600),
            "a subagent's 5-minute write must not shorten the main conversation's cache"
        );

        let wrote_5m = finish(&[
            r#"{"type":"result","is_error":false,"result":"ok","usage":{"input_tokens":2,"cache_creation_input_tokens":10,"cache_read_input_tokens":5,"output_tokens":5,"cache_creation":{"ephemeral_5m_input_tokens":10,"ephemeral_1h_input_tokens":0}}}"#,
        ]);
        assert_eq!(wrote_5m.ttl_secs, Some(300));

        let row = store.get_mission(&op, &mission.id).expect("mission");
        sup.clear_context(&op, &row, None).expect("clear context");
        let row = store.get_mission(&op, &mission.id).expect("mission");
        let (state, _) = sup.get_mission_run_states(&row, &[]);
        assert_eq!(state.cache_ttl_secs, None);
        assert_eq!(state.cache_touched_at, None);
        assert_eq!(state.last_turn_cache_read_tokens, 0);
    }

    #[test]
    fn codex_turn_usage_is_the_growth_of_the_thread_totals() {
        let total = |input, cached| StreamUsageDelta {
            input_tokens: input,
            cache_read_tokens: cached,
            ..StreamUsageDelta::default()
        };
        let prev = TokenUsage {
            input_tokens: 1_000,
            cache_read_tokens: 50_000,
            ..TokenUsage::default()
        };
        assert_eq!(
            cumulative_turn_delta(total(1_200, 59_800), &prev),
            total(200, 9_800)
        );
        assert_eq!(
            cumulative_turn_delta(total(700, 0), &prev),
            total(700, 0),
            "smaller totals mean a new thread"
        );
    }

    #[test]
    fn system_prompt_shows_the_configured_crew_default_and_pin_add() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Defaults", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let worker = store
            .spawn_worker(&op, &mission.id, "Scout", "Look", ProviderPlan::Claude)
            .expect("worker");
        for allow_agent_override in [true, false] {
            store
                .set_worker_defaults(
                    &op,
                    &helmroom_core::contract::UpdateWorkerDefaultsRequest {
                        default_provider: ProviderPlan::Codex,
                        default_model: "gpt-5.4".to_string(),
                        default_reasoning: ReasoningEffort::High,
                        allow_agent_override,
                        max_concurrent_workers: None,
                    },
                )
                .expect("set defaults");
            let captain = sup.render_node_system_prompt(&mission, None, None, None);
            let crew = sup.render_node_system_prompt(&mission, Some(&worker), None, None);
            let expected = format!(
                "Configured Crew Default: {} / gpt-5.4 (high). Always omit --provider, --model, and --reasoning",
                ProviderPlan::Codex.display_name()
            );
            for prompt in [&captain, &crew] {
                assert!(prompt.contains(&expected));
                assert_eq!(
                    prompt.contains("UNLESS `helmroom usage --json` shows"),
                    allow_agent_override
                );
            }
            assert!(captain.contains("helmroom pin add|list|show|edit|delete"));
            assert!(!captain.contains("helmroom pin create"));
        }
    }

    fn new_run(store: &CaptainStore, mission: &Mission, worker: Option<&WorkerId>) -> String {
        store
            .create_agent_run(&NewAgentRun {
                workspace_id: mission.workspace_id.clone(),
                mission_id: mission.id.clone(),
                worker_id: worker.cloned(),
                actor_name: "Agent".to_string(),
                provider: ProviderPlan::Claude,
                model: "m".to_string(),
                program: "claude".to_string(),
                workdir: String::new(),
                reply_dest_json: "\"Human\"".to_string(),
                had_session: false,
                steer_message: None,
            })
            .expect("run")
            .id
    }

    fn mission_and_worker(store: &CaptainStore) -> (Principal, Mission, Worker) {
        let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
        let mission = store
            .create_mission(&op, "Cap", "Goal", "", "main", ProviderPlan::Claude)
            .expect("mission");
        let worker = store
            .spawn_worker(&op, &mission.id, "Scout", "Look", ProviderPlan::Claude)
            .expect("worker");
        let worker = store
            .transition_worker(&op, &worker.id, WorkerTransition::Start, None)
            .expect("start");
        (op, mission, worker)
    }

    #[cfg(unix)]
    fn sleeping_harness(dir: &Path, run_id: &str) -> DetachedRunnerHandle {
        spawn_detached_harness(
            &dir.join("runs"),
            run_id,
            0,
            ProviderPlan::Claude,
            Path::new("/bin/sleep"),
            &["20".to_string()],
            dir,
            &[],
            &[],
        )
        .expect("spawn")
    }

    #[test]
    fn every_explicit_crew_message_survives_until_the_captain_reads_it() {
        let (_tmp, _store, sup) = setup_live_supervisor();
        let ws = WorkspaceId::default_workspace();
        let mid = MissionId::parse("m-merge").expect("mid");
        for (n, (body, kind)) in [
            ("auto note one", CrewReportKind::TurnCompleted),
            ("found bug A", CrewReportKind::ExplicitMessage),
            ("found bug B", CrewReportKind::ExplicitMessage),
            ("crashed once", CrewReportKind::Failed),
            ("found bug C", CrewReportKind::ExplicitMessage),
            ("crashed twice", CrewReportKind::Failed),
            ("auto note two", CrewReportKind::TurnCompleted),
        ]
        .into_iter()
        .enumerate()
        {
            let item = make_inbox_item(
                &format!("q-{n}"),
                QueuedTurnKind::CrewReport,
                "Scout",
                body,
                100,
                Some("w-1"),
                Some(kind),
            );
            sup.upsert_inbox_item(&ws, &mid, None, item);
        }
        let batch = sup.pop_coalesced_batch(&ws, &mid, None, 0).expect("batch");
        for kept in ["found bug A", "found bug B", "found bug C", "crashed twice"] {
            assert!(batch.prompt.contains(kept), "lost {kept}: {}", batch.prompt);
        }
        for merged in ["auto note", "crashed once"] {
            assert!(!batch.prompt.contains(merged), "kept {merged}");
        }
        assert!(!batch.allow_silent);
    }

    #[test]
    fn persisted_runs_remember_whether_they_may_stay_silent() {
        let agent = WorkerReplyDestination::Agent {
            mission_id: MissionId::parse("m-1").expect("mid"),
            worker_id: None,
            name: "Peer".to_string(),
            relation: ChatRelation::PeerCaptain,
        };
        for dest in [
            WorkerReplyDestination::Human,
            WorkerReplyDestination::Internal,
            agent,
        ] {
            for silent in [true, false] {
                let raw = encode_run_reply_dest(&dest, silent);
                let (back, back_silent) = decode_run_reply_dest(&raw);
                assert_eq!(back_silent, silent);
                assert_eq!(
                    serde_json::to_string(&back).expect("json"),
                    serde_json::to_string(&dest).expect("json")
                );
            }
        }
        let (dest, silent) = decode_run_reply_dest("\"Human\"");
        assert!(matches!(dest, WorkerReplyDestination::Human) && !silent);
    }

    #[test]
    fn a_finishing_turn_never_restores_a_context_that_was_replaced() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let (op, mission, worker) = mission_and_worker(&store);
        let ws = mission.workspace_id.clone();
        store
            .set_captain_session(&ws, &mission.id, "old")
            .expect("session");
        let outcome = || HarnessRunOutcome {
            observed_session_id: Some("old".to_string()),
            final_reply: "answer".to_string(),
            summary_usage: Some(StreamUsageDelta {
                input_tokens: 500,
                output_tokens: 5,
                ..StreamUsageDelta::default()
            }),
            exit_code: Some(0),
            ..HarnessRunOutcome::default()
        };
        sup.clear_context(&op, &mission, None).expect("clear");
        sup.finalize_captain_turn(
            ws.clone(),
            &mission.id,
            "Cap",
            ProviderPlan::Claude,
            mission.captain_model.clone(),
            "claude",
            true,
            &WorkerReplyDestination::Human,
            false,
            &outcome(),
            "run-cleared",
        );
        let row = store.get_mission(&op, &mission.id).expect("mission");
        assert_eq!(row.captain_session_id, None);
        assert_eq!(row.usage.input_tokens, 0);
        assert!(
            store
                .list_chat_messages(&op, &mission.id, None)
                .expect("chat")
                .iter()
                .any(|m| m.body == "answer"),
            "the answer itself is still delivered"
        );

        store
            .update_worker_profile(
                &op,
                &worker.id,
                ProviderPlan::Codex,
                "gpt-5.4",
                ReasoningEffort::High,
                None,
            )
            .expect("switch");
        sup.finalize_worker_turn(
            ws,
            mission.id.clone(),
            &worker.id,
            worker.name.clone(),
            ProviderPlan::Claude,
            worker.model.clone(),
            "claude",
            false,
            &WorkerReplyDestination::Human,
            &outcome(),
            "run-switched",
        );
        let row = store.get_worker(&op, &worker.id).expect("worker");
        assert_eq!(row.session_id, None, "a Claude session is useless to Codex");
        assert_eq!(row.state, WorkerState::ReadyForReview);
        let (_, states) = sup.get_mission_run_states(&mission, std::slice::from_ref(&row));
        assert_eq!(states[worker.id.as_str()].provider, ProviderPlan::Codex);
    }

    #[test]
    fn pi_recovers_from_a_retried_error_and_claude_text_with_a_tool_keeps_the_turn_open() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let (_op, mission, _worker) = mission_and_worker(&store);
        let error = r#"{"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"overloaded"}}"#;
        let tool = r#"{"type":"tool_execution_start","toolName":"bash","args":{}}"#;
        let answer = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"done"}],"stopReason":"stop"}}"#;
        let pi =
            |lines: &[&str]| outcome_from_lines(&sup, &mission, ProviderPlan::OpenRouter, lines);
        let failed = pi(&[error]);
        assert!(!failed.succeeded_cleanly());
        assert_eq!(failed.failure_reason, "overloaded");
        let recovered = pi(&[error, tool, answer]);
        assert!(recovered.succeeded_cleanly());
        assert_eq!(recovered.tool_calls_seen, 1);

        let ended = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"a"}],"stop_reason":"end_turn"}}"#;
        let mixed = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"b"},{"type":"tool_use","id":"t","name":"Bash","input":{}}],"stop_reason":"tool_use"}}"#;
        let claude = outcome_from_lines(&sup, &mission, ProviderPlan::Claude, &[ended, mixed]);
        assert!(!claude.turn_ended_seen);
        assert_eq!(claude.tool_calls_seen, 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_started_for_a_stopped_run_is_killed() {
        let (tmp, store, sup) = setup_live_supervisor();
        let (_op, mission, _worker) = mission_and_worker(&store);
        let run_id = new_run(&store, &mission, None);
        store
            .cancel_agent_runs_for_captain(&mission.id)
            .expect("stop");
        let mut handle = sleeping_harness(tmp.path(), &run_id);
        sup.track_run_process(&run_id, &handle).await;
        let status = handle.child.as_mut().expect("child").wait().expect("wait");
        assert!(!status.success());
        assert!(store.is_agent_run_cancelled(&run_id));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn archiving_kills_what_still_runs_under_the_captain() {
        for through_supervisor in [true, false] {
            let (tmp, store, sup) = setup_live_supervisor();
            let (op, mission, worker) = mission_and_worker(&store);
            let mut handles = Vec::new();
            for wid in [None, Some(&worker.id)] {
                let run_id = new_run(&store, &mission, wid);
                let handle = sleeping_harness(tmp.path(), &run_id);
                sup.track_run_process(&run_id, &handle).await;
                handles.push(handle);
            }
            sup.stop_unowned_runs().await;
            for handle in &mut handles {
                let child = handle.child.as_mut().expect("child");
                assert!(matches!(child.try_wait(), Ok(None)), "still owned");
            }
            if through_supervisor {
                sup.archive_mission_execution(&op, &mission.id)
                    .await
                    .expect("archive");
            } else {
                store.archive_mission(&op, &mission.id).expect("archive");
                sup.stop_unowned_runs().await;
            }
            for handle in &mut handles {
                let status = handle.child.as_mut().expect("child").wait().expect("wait");
                assert!(!status.success());
            }
            assert!(store.list_unfinished_agent_runs().expect("runs").is_empty());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_abandoned_one_off_process_does_not_outlive_its_caller() {
        let (tmp, store, sup) = setup_live_supervisor();
        let (_op, mission, _worker) = mission_and_worker(&store);
        let pid = Arc::new(AtomicU32::new(0));
        let mut target = RunStateTarget {
            sup: &sup,
            workspace_id: &mission.workspace_id,
            mission_id: &mission.id,
            worker_id: None,
            provider: ProviderPlan::Claude,
            model: "m",
            session_active: true,
            started_at: SystemClock.now(),
            pid_atom: Arc::clone(&pid),
            last_activity_at: Arc::new(AtomicI64::new(0)),
        };
        let timed_out = tokio::time::timeout(
            Duration::from_millis(300),
            run_harness_once(
                Path::new("/bin/sleep"),
                &["60".to_string()],
                &tmp.path().to_path_buf(),
                ProviderPlan::Claude,
                &[],
                &[],
                None,
                &mut target,
            ),
        )
        .await;
        assert!(timed_out.is_err());
        let pid = pid.load(Ordering::Acquire);
        assert!(pid > 0);
        for _ in 0..100 {
            if !is_os_pid_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("process {pid} is still running");
    }

    #[tokio::test]
    async fn a_message_that_cannot_be_delivered_is_answered_instead_of_dropped() {
        let (_tmp, store, sup) = setup_live_supervisor();
        let (op, mission, worker) = mission_and_worker(&store);
        let ws = mission.workspace_id.clone();
        for wid in [None, Some(&worker.id)] {
            let item = make_inbox_item("q", QueuedTurnKind::Human, "You", "hi", 1, None, None);
            sup.upsert_inbox_item(&ws, &mission.id, wid, item);
            let batch = sup
                .pop_coalesced_batch(&ws, &mission.id, wid, 0)
                .expect("batch");
            match wid {
                Some(wid) => {
                    sup.run_single_worker_batch(&ws, &mission.id, wid, batch)
                        .await;
                }
                None => sup.run_single_captain_batch(&ws, &mission.id, batch).await,
            }
            let chat = store
                .list_chat_messages(&op, &mission.id, wid)
                .expect("chat");
            assert!(
                chat.iter()
                    .any(|m| m.body.starts_with("Message not delivered: No ")),
                "{chat:?}"
            );
            let states = sup.run_states.lock();
            assert_eq!(states[&run_state_key(&mission.id, wid)].phase, "error");
        }
    }

    #[tokio::test]
    async fn stopping_a_crewmate_that_waits_for_a_slot_drops_its_message() {
        let (tmp, store, sup) = setup_live_supervisor();
        let (op, mission, worker) = mission_and_worker(&store);
        let ws = mission.workspace_id.clone();
        store
            .create_provider_account(
                &op,
                &helmroom_core::contract::CreateAccountRequest {
                    provider: ProviderPlan::Claude,
                    label: "Seat".to_string(),
                    auth_method: "setup_token".to_string(),
                    workspace_ref: String::new(),
                    cli_command: std::env::current_exe().expect("exe").display().to_string(),
                    config_dir: tmp.path().join("cfg").display().to_string(),
                    env_var_name: String::new(),
                    secret_value: "sk-ant-oat01-test".to_string(),
                    is_default: true,
                },
            )
            .expect("account");
        sup.preflight_live_chat(&ws, ProviderPlan::Claude)
            .expect("the test needs a deliverable message");
        store
            .set_worker_defaults(
                &op,
                &helmroom_core::contract::UpdateWorkerDefaultsRequest {
                    default_provider: ProviderPlan::Claude,
                    default_model: String::new(),
                    default_reasoning: ReasoningEffort::High,
                    allow_agent_override: true,
                    max_concurrent_workers: Some(1),
                },
            )
            .expect("one slot");
        *sup.active_worker_slots.lock() = 1;
        sup.enqueue_worker_turn(
            ws,
            mission.id.clone(),
            worker.id.clone(),
            QueuedTurnKind::Human,
            "You".to_string(),
            "do it".to_string(),
            WorkerReplyDestination::Human,
        );
        let waiting = || {
            sup.active_worker_tasks.lock().contains_key(&worker.id)
                && !sup.has_queued_inbox(&mission.id, Some(&worker.id))
        };
        for _ in 0..200 {
            if waiting() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(waiting(), "the message left the queue and waits for a slot");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(store.list_unfinished_agent_runs().expect("runs").is_empty());
        sup.cancel_worker_turn(&op, &mission, &worker, CancelTurnMode::StopAll)
            .await
            .expect("stop");
        *sup.active_worker_slots.lock() = 0;
        sup.slot_notify.notify_waiters();
        for _ in 0..300 {
            if !sup.is_mission_or_worker_busy(&mission.id, Some(&worker.id)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!sup.is_mission_or_worker_busy(&mission.id, Some(&worker.id)));
        assert!(store.list_unfinished_agent_runs().expect("runs").is_empty());
        assert!(
            store
                .list_chat_messages(&op, &mission.id, Some(&worker.id))
                .expect("chat")
                .is_empty(),
            "a stopped message must not run"
        );
    }

    #[tokio::test]
    async fn a_crewmate_lost_in_a_crash_is_reported_to_its_captain() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let long_ago = Arc::new(helmroom_core::clock::FixedClock::new(1_760_000_000));
        let store = Arc::new(
            CaptainStore::open_with_clock(tmp.path().join("captain.db"), long_ago).expect("store"),
        );
        let sup = Arc::new(Supervisor::new(
            Arc::clone(&store),
            RuntimeMode::Live,
            "http://127.0.0.1:0".to_string(),
        ));
        let (op, mission, worker) = mission_and_worker(&store);
        assert_eq!(sup.reconcile_orphaned_workers(false), 1);
        assert_eq!(
            store.get_worker(&op, &worker.id).expect("worker").state,
            WorkerState::Failed
        );
        let pending = sup.pending_crew_reports.lock();
        let entries = &pending[&mission.id].entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, CrewReportKind::Failed);
    }

    #[test]
    fn resolve_harness_reply_diagnoses_empty_agy_resumed_session_and_common_failures() {
        // Exact reported Gemini agy exit-0 empty-run warning on a resumed session -> Clear context hint
        let agy_resumed = resolve_harness_reply(
            ProviderPlan::Gemini,
            "agy",
            "",
            "",
            "",
            &[],
            "warning: run ended with no output and no recorded error",
            "",
            Some(0),
            true,
        );
        assert!(agy_resumed.contains("Suggested fix:"));
        assert!(agy_resumed.contains("Clear context"));

        // Same empty exit-0 on a fresh (non-resumed) session -> retry/credentials hint, not stale session
        let agy_fresh = resolve_harness_reply(
            ProviderPlan::Gemini,
            "agy",
            "",
            "",
            "",
            &[],
            "warning: run ended with no output and no recorded error",
            "",
            Some(0),
            false,
        );
        assert!(agy_fresh.contains("Suggested fix:"));
        assert!(agy_fresh.contains("Plans & Usage"));

        // Context limit -> Compact or Clear context
        let ctx_full = resolve_harness_reply(
            ProviderPlan::Claude,
            "claude",
            "",
            "prompt is too long: 210000 tokens > 200000 maximum",
            "",
            &[],
            "",
            "",
            Some(1),
            true,
        );
        assert!(ctx_full.contains("Compact context"));
        assert!(ctx_full.contains("Clear context"));

        // Auth failure -> reconnect in Settings
        let auth = resolve_harness_reply(
            ProviderPlan::Codex,
            "codex",
            "",
            "",
            "",
            &[],
            "HTTP 401 Unauthorized: token expired",
            "",
            Some(1),
            false,
        );
        assert!(auth.contains("Reconnect this seat"));

        // Rate limit -> wait or switch account/model
        let rate = resolve_harness_reply(
            ProviderPlan::Claude,
            "claude",
            "",
            "HTTP 429 rate limit exceeded",
            "",
            &[],
            "",
            "",
            Some(1),
            true,
        );
        assert!(rate.contains("rate limit"));
        assert!(rate.contains("switch to another connected account"));

        // Unsupported model -> pick another model
        let model = resolve_harness_reply(
            ProviderPlan::OpenCode,
            "opencode",
            "",
            "model not found: foo/bar",
            "",
            &[],
            "",
            "",
            Some(1),
            false,
        );
        assert!(model.contains("Choose another model"));

        // Normal successful reply mentioning error keywords in prose must NEVER get a bogus Suggested fix
        let prose = resolve_harness_reply(
            ProviderPlan::Gemini,
            "agy",
            "I fixed the HTTP 401 unauthorized and rate limit error handling.",
            "",
            "",
            &[],
            "",
            "",
            Some(0),
            true,
        );
        assert!(!prose.contains("Suggested fix:"));
    }
}

#[cfg(test)]
#[path = "supervisor_proptests.rs"]
mod proptests;
