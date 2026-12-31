//! Admission for one Captain. SQLite owns durable occupancy. Reservations only
//! bridge the gap between deciding to start a VM and writing its instance row.
use super::*;
use helmroom_core::{MissionSandboxPolicy, SandboxPolicyFallback, SandboxPoolRouting};
use tokio::sync::Notify;

#[derive(Default)]
pub(super) struct MissionSlots {
    pending: Mutex<Vec<Pending>>,
    changed: Notify,
}

#[derive(PartialEq)]
struct Pending {
    profile: SandboxProfileId,
    // None for detached copies. Some(None) is the shared/Captain owner.
    owner: Option<Option<WorkerId>>,
}

pub(super) struct Reservation {
    slots: Arc<MissionSlots>,
    pending: Option<Pending>,
}

impl Reservation {
    pub(super) fn reserved(&self) -> bool {
        self.pending.is_some()
    }

    // Hold the admission lock during the handover so a concurrent turn sees
    // either the reservation or the durable row, never both.
    pub(super) fn commit<T>(mut self, save: impl FnOnce() -> T) -> T {
        let mut pending = self.slots.pending.lock();
        let result = save();
        if let Some(item) = self.pending.take() {
            remove(&mut pending, &item);
        }
        self.slots.changed.notify_waiters();
        result
    }
}

fn remove(pending: &mut Vec<Pending>, item: &Pending) {
    if let Some(i) = pending.iter().position(|p| p == item) {
        pending.swap_remove(i);
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(item) = self.pending.take() {
            remove(&mut self.slots.pending.lock(), &item);
            self.slots.changed.notify_waiters();
        }
    }
}

#[derive(Debug)]
pub enum TurnPlacement {
    Remote(Box<SandboxTurn>),
    Local(String),
}

pub(super) enum StartError {
    Retry,
    Permanent(CaptainError),
    Provider(CaptainError),
}

impl From<CaptainError> for StartError {
    fn from(err: CaptainError) -> Self {
        let transient = matches!(
            provider_failure(&err.message),
            ProviderFailure::Unreachable | ProviderFailure::TimedOut | ProviderFailure::Outage
        ) || matches!(
            crate::sandbox::http_util::http_status_of(&err.message),
            Some(408 | 429)
        ) || matches!(err.code, ErrorCode::RateLimited | ErrorCode::Overloaded)
            || (err.code == ErrorCode::ProviderUnavailable
                && err.message.to_ascii_lowercase().contains("capacity")
                && provider_failure(&err.message) != ProviderFailure::Credential);
        if transient {
            Self::Provider(err)
        } else {
            Self::Permanent(err)
        }
    }
}

fn full(used: usize, limit: u32) -> CaptainError {
    CaptainError::new(
        ErrorCode::Conflict,
        format!("Parallel VM limit reached ({used} of {limit} slots in use for this Captain)."),
        "Pause or destroy a VM, or raise the limit.",
    )
}

fn owner(profile: &SandboxProfile, worker: Option<&WorkerId>) -> Option<WorkerId> {
    match profile.topology {
        SandboxTopology::SharedCaptain => None,
        SandboxTopology::IsolatedPerAgent => worker.cloned(),
    }
}

enum Admission {
    Wait(usize, u32),
    Sharing,
    Start(Box<SandboxProfile>, Reservation),
}

impl SandboxManager {
    fn slots(&self, mid: &MissionId) -> Arc<MissionSlots> {
        Arc::clone(self.slots.lock().entry(mid.clone()).or_default())
    }

    pub(crate) fn notify_slots(&self, mid: &MissionId) {
        if let Some(slots) = self.slots.lock().get(mid) {
            slots.changed.notify_waiters();
        }
    }

    pub(super) fn manual_slot(
        &self,
        vm: &SandboxInstance,
        fork: bool,
    ) -> Result<Reservation, CaptainError> {
        let slots = self.slots(&vm.mission_id);
        let mut pending = slots.pending.lock();
        let policy = self
            .store
            .mission_sandbox_policy(&vm.workspace_id, &vm.mission_id)?;
        let rows = self
            .store
            .occupied_sandbox_slots(&vm.workspace_id, &vm.mission_id)?;
        let needed = fork || !rows.iter().any(|row| row.id == vm.id);
        let used = pending.len() + rows.len();
        if needed
            && let Some(limit) = policy.max_parallel
            && used >= limit as usize
        {
            return Err(full(used, limit));
        }
        let item = || Pending {
            profile: vm.profile_id.clone(),
            owner: None,
        };
        if needed {
            pending.push(item());
        }
        drop(pending);
        Ok(Reservation {
            slots,
            pending: needed.then(item),
        })
    }

    pub(super) fn enabled_pool(
        &self,
        ws: &WorkspaceId,
        mid: &MissionId,
        worker: Option<&WorkerId>,
    ) -> Result<(MissionSandboxPolicy, Vec<SandboxProfile>), CaptainError> {
        let (policy, mut pool) = self.store.sandbox_turn_pool(ws, mid, worker)?;
        if pool.first().is_some_and(|p| p.kind.is_local()) {
            pool.clear();
        }
        if !pool.is_empty() && !pool.iter().any(|p| p.enabled) {
            return Err(CaptainError::new(
                ErrorCode::Conflict,
                format!(
                    "Sandbox profile \"{}\" is disabled, and no enabled profile is available.",
                    pool[0].name
                ),
                "Enable a remote profile or assign another one. Nothing ran on this machine.",
            ));
        }
        pool.retain(|p| p.enabled);
        Ok((policy, pool))
    }

    fn admit(
        &self,
        slots: &Arc<MissionSlots>,
        mid: &MissionId,
        worker: Option<&WorkerId>,
        policy: &MissionSandboxPolicy,
        mut pool: Vec<SandboxProfile>,
    ) -> Result<Admission, CaptainError> {
        let mut pending = slots.pending.lock();
        let rows = self
            .store
            .occupied_sandbox_slots(&pool[0].workspace_id, mid)?;
        let reusable = |p: &SandboxProfile| {
            rows.iter().any(|row| {
                row.profile_id == p.id
                    && !row.detached
                    && row.worker_id == owner(p, worker)
                    && matches!(row.state, SandboxState::Starting | SandboxState::Running)
            })
        };
        let sharing = |p: &SandboxProfile| {
            pending
                .iter()
                .any(|r| r.profile == p.id && r.owner == Some(owner(p, worker)))
        };
        pool.sort_by_key(|p| {
            let load = if policy.routing == SandboxPoolRouting::BalanceLoad {
                rows.iter().filter(|row| row.profile_id == p.id).count()
                    + pending.iter().filter(|r| r.profile == p.id).count()
            } else {
                0
            };
            (!reusable(p), !sharing(p), load)
        });
        let profile = pool.remove(0);
        let mut slot = Reservation {
            slots: Arc::clone(slots),
            pending: None,
        };
        if !reusable(&profile) {
            if sharing(&profile) {
                return Ok(Admission::Sharing);
            }
            let used = pending.len() + rows.len();
            if let Some(limit) = policy.max_parallel
                && used >= limit as usize
            {
                return Ok(Admission::Wait(used, limit));
            }
            let item = || Pending {
                profile: profile.id.clone(),
                owner: Some(owner(&profile, worker)),
            };
            pending.push(item());
            slot.pending = Some(item());
        }
        Ok(Admission::Start(Box::new(profile), slot))
    }

    /// All retries finish before the first guest command. Once preparation
    /// starts, sync and execution failures can never cause a local replay.
    #[allow(clippy::too_many_arguments)]
    pub async fn begin_turn(
        &self,
        initial: SandboxProfile,
        mid: &MissionId,
        worker: Option<&WorkerId>,
        parent: Option<&WorkerId>,
        skills: &[AttachedSkillRef],
        cancel: &CancelToken,
        on_stage: &(dyn Fn(TurnStage) + Send + Sync),
    ) -> Result<TurnPlacement, CaptainError> {
        let slots = self.slots(mid);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        let mut tried = Vec::new();
        let mut names = Vec::new();
        let mut queued = false;
        let cancelled = || {
            CaptainError::new(
                ErrorCode::Conflict,
                "VM slot request cancelled.",
                "Start a new turn to try again.",
            )
        };
        loop {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let notified = slots.changed.notified();
            let (policy, mut pool) = self.enabled_pool(&initial.workspace_id, mid, worker)?;
            pool.retain(|p| !tried.contains(&p.id));
            if pool.is_empty() {
                return Err(CaptainError::new(
                    ErrorCode::Conflict,
                    "Sandbox policy changed while waiting.",
                    "Start a new turn under the current policy.",
                ));
            }
            let last = pool.len() == 1;
            let fallback = if queued && policy.fallback == SandboxPolicyFallback::Local {
                SandboxPolicyFallback::FailClosed
            } else {
                policy.fallback
            };
            match self.admit(&slots, mid, worker, &policy, pool)? {
                Admission::Start(profile, slot) => {
                    on_stage(TurnStage::StartingVm(profile.kind));
                    match self
                        .ensure_instance(&profile, mid, worker, parent, slot)
                        .await
                    {
                        Ok((instance, driver, ctx)) => {
                            if cancel.is_cancelled() {
                                return Err(cancelled());
                            }
                            on_stage(TurnStage::CopyingWorkspace);
                            let turn = self
                                .copy_workspace(
                                    *profile, mid, instance, driver, ctx, skills, cancel,
                                )
                                .await?;
                            return Ok(TurnPlacement::Remote(Box::new(turn)));
                        }
                        Err(StartError::Retry) => continue,
                        Err(StartError::Permanent(err)) => return Err(err),
                        Err(StartError::Provider(err)) => {
                            names.push(profile.name);
                            tried.push(profile.id);
                            if !last {
                                continue;
                            }
                            let providers = names.join(", ");
                            if fallback == SandboxPolicyFallback::Local
                                && self.enabled_pool(&initial.workspace_id, mid, worker)?.0
                                    == policy
                            {
                                return Ok(TurnPlacement::Local(format!(
                                    "Ran on this machine because the sandbox providers were unavailable ({providers})."
                                )));
                            }
                            if names.len() == 1 {
                                return Err(err);
                            }
                            return Err(CaptainError::new(
                                ErrorCode::ProviderUnavailable,
                                format!(
                                    "None of these sandbox profiles could start a VM: {providers}."
                                ),
                                "Check the providers and try again.",
                            ));
                        }
                    }
                }
                Admission::Wait(used, limit) => match fallback {
                    SandboxPolicyFallback::FailClosed => return Err(full(used, limit)),
                    SandboxPolicyFallback::Local => {
                        let notice = if limit == 1 {
                            "Ran on this machine because the only VM slot was in use.".to_string()
                        } else {
                            format!(
                                "Ran on this machine because all {limit} parallel VM slots were in use."
                            )
                        };
                        return Ok(TurnPlacement::Local(notice));
                    }
                    SandboxPolicyFallback::Queue => {
                        queued = true;
                        on_stage(TurnStage::Waiting(used, limit));
                    }
                },
                Admission::Sharing => {
                    queued = true;
                }
            }
            tokio::select! {
                biased;
                ()=cancel.cancelled()=>return Err(cancelled()),
                ()=tokio::time::sleep_until(deadline)=>return Err(CaptainError::new(ErrorCode::Conflict,"Timed out waiting for a VM slot.","Pause or destroy a VM and try again.")),
                ()=notified=>{},
                // Legacy assignment and cascade deletion can change the pool without a VM action.
                ()=tokio::time::sleep(Duration::from_secs(2))=>{},
            }
        }
    }
}
